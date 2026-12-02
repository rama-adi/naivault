//! Stream and metadata codecs. Compression runs above the page layer, and
//! callers can encode outside any lock and hand the result to a write.

use ring::digest::{Context, SHA256, digest};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    None,
    Zstd,
    ZstdMax,
}

pub const ZSTD_LEVEL: i32 = 3;
pub const ZSTD_MAX_LEVEL: i32 = 19;

impl Codec {
    pub fn code(self) -> i64 {
        match self {
            Self::None => 0,
            Self::Zstd => 1,
            Self::ZstdMax => 2,
        }
    }

    pub fn from_code(code: i64) -> Result<Self> {
        match code {
            0 => Ok(Self::None),
            1 => Ok(Self::Zstd),
            2 => Ok(Self::ZstdMax),
            _ => Err(Error::corrupt(format!("unknown codec {code}"))),
        }
    }

    pub fn level(self) -> Option<i32> {
        match self {
            Self::None => None,
            Self::Zstd => Some(ZSTD_LEVEL),
            Self::ZstdMax => Some(ZSTD_MAX_LEVEL),
        }
    }
}

/// Bytes as stored: after compression, before page encryption. For
/// [`Codec::None`] the plain size is always the byte length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    codec: Codec,
    plain_size: u64,
    bytes: Vec<u8>,
}

impl Encoded {
    /// Compresses `plain` with `codec`. A stream zstd does not shrink is kept
    /// as `Codec::None`, so a rewrite never grows (compaction relies on it).
    pub fn encode(plain: &[u8], codec: Codec) -> Result<Self> {
        let Some(level) = codec.level() else {
            return Ok(Self::raw(plain.to_vec()));
        };
        let compressed =
            zstd::bulk::compress(plain, level).map_err(|_| Error::Invalid("compression failed"))?;
        if compressed.len() >= plain.len() {
            return Ok(Self::raw(plain.to_vec()));
        }
        Ok(Self {
            codec,
            plain_size: plain.len() as u64,
            bytes: compressed,
        })
    }

    pub fn raw(bytes: Vec<u8>) -> Self {
        Self {
            codec: Codec::None,
            plain_size: bytes.len() as u64,
            bytes,
        }
    }

    /// Already-encoded bytes, e.g. copied from another store. Refused if
    /// they are not compressed but `plain_size` is not their length.
    pub fn stored(bytes: Vec<u8>, codec: Codec, plain_size: u64) -> Result<Self> {
        if codec == Codec::None && plain_size != bytes.len() as u64 {
            return Err(Error::Invalid("uncompressed bytes with another plain size"));
        }
        Ok(Self {
            codec,
            plain_size,
            bytes,
        })
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// Size after decoding.
    pub fn plain_size(&self) -> u64 {
        self.plain_size
    }

    /// The stored bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn decode(self) -> Result<Vec<u8>> {
        match self.codec {
            Codec::None => Ok(self.bytes),
            Codec::Zstd | Codec::ZstdMax => {
                let capacity =
                    usize::try_from(self.plain_size).map_err(|_| Error::corrupt("stream size"))?;
                let plain = zstd::bulk::decompress(&self.bytes, capacity)
                    .map_err(|_| Error::corrupt("stream failed to decompress"))?;
                if plain.len() as u64 != self.plain_size {
                    return Err(Error::corrupt("stream size mismatch"));
                }
                Ok(plain)
            }
        }
    }

    pub fn digest(&self) -> [u8; 32] {
        sha256(&self.bytes)
    }
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    digest(&SHA256, bytes).as_ref().try_into().unwrap()
}

/// Below this many bytes, hashing on a helper thread costs more than it
/// saves.
const ALONGSIDE_MIN: usize = 1 << 20;

/// SHA-256 of `bytes`, computed while `work` runs: on a helper thread for
/// large inputs, since SHA-256 is slower than encrypting and writing them.
pub(crate) fn sha256_alongside<T>(
    bytes: &[u8],
    work: impl FnOnce() -> Result<T>,
) -> Result<([u8; 32], T)> {
    if bytes.len() < ALONGSIDE_MIN {
        let value = work()?;
        return Ok((sha256(bytes), value));
    }
    std::thread::scope(|scope| {
        let hasher = scope.spawn(|| sha256(bytes));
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
