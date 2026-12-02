//! Stream and metadata codecs. Compression runs above the page layer, and
//! callers can encode outside any lock and hand the result to a write.

use ring::digest::{SHA256, digest};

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

/// Bytes as stored: after compression, before page encryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    pub codec: Codec,
    pub plain_size: u64,
    pub bytes: Vec<u8>,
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

    /// Already-encoded bytes, e.g. copied from another store.
    pub fn stored(bytes: Vec<u8>, codec: Codec, plain_size: u64) -> Self {
        Self {
            codec,
            plain_size,
            bytes,
        }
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
