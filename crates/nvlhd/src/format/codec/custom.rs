//! [`StreamCodec`]: codecs an application brings, registered with
//! [`Options::codec`](crate::Options::codec) and named in the index by
//! their [`CodecName`].

use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::format::codec::Codec;
use crate::ids::CodecName;

/// A stream codec an application brings: how plain bytes become stored
/// bytes and back. Register it with [`Options::codec`](crate::Options::codec),
/// then write with [`Codec::Custom`]`(its name)`; or encode with
/// [`Encoded::encode_with`](crate::Encoded::encode_with) outside any
/// container.
///
/// A custom codec reads in order: a [`StreamReader`](crate::StreamReader)
/// seeks in its stream by decoding from the start, as for [`Codec::Zstd`].
///
/// Only the encoder and the decoder are required; [`Self::encode`] and
/// [`Self::decode`] are one-shot fast paths for a whole buffer that
/// default to the streaming ones.
///
/// ```
/// use std::io::{self, BufRead, Read, Write};
/// use nvlhd::{CodecName, EncodeWrite, StreamCodec};
///
/// /// Stores bytes as they are: a codec only in name.
/// #[derive(Debug)]
/// struct Identity;
///
/// struct Passthrough<'w>(Box<dyn Write + Send + 'w>);
///
/// impl Write for Passthrough<'_> {
///     fn write(&mut self, buf: &[u8]) -> io::Result<usize> { self.0.write(buf) }
///     fn flush(&mut self) -> io::Result<()> { self.0.flush() }
/// }
///
/// impl EncodeWrite for Passthrough<'_> {
///     fn finish(mut self: Box<Self>) -> io::Result<()> { self.0.flush() }
/// }
///
/// impl StreamCodec for Identity {
///     fn name(&self) -> CodecName {
///         CodecName::new("identity-v1")
///     }
///     fn encoder<'w>(&self, out: Box<dyn Write + Send + 'w>) -> io::Result<Box<dyn EncodeWrite + 'w>> {
///         Ok(Box::new(Passthrough(out)))
///     }
///     fn decoder<'r>(&self, input: Box<dyn BufRead + Send + 'r>) -> io::Result<Box<dyn Read + Send + 'r>> {
///         Ok(input)
///     }
/// }
/// ```
pub trait StreamCodec: Send + Sync + fmt::Debug {
    /// The name the codec is recorded under in the index: stable forever,
    /// and the same every call. 1 to 16 bytes of UTF-8, and not a built-in
    /// codec's name (`"none"`, `"zstd"`, `"zstd-max"`, `"zstd-seekable"`).
    /// Version it in the name (`"lz4-frame-v1"`): a stream written with one
    /// encoding must always decode with the codec of that name.
    fn name(&self) -> CodecName;

    /// A streaming encoder: plain bytes are written to it, and it writes
    /// the stored bytes to `out`. [`EncodeWrite::finish`] writes whatever
    /// it still holds.
    ///
    /// # Errors
    ///
    /// Any error setting the encoder up.
    fn encoder<'w>(&self, out: Box<dyn Write + Send + 'w>)
    -> io::Result<Box<dyn EncodeWrite + 'w>>;

    /// A streaming decoder: reads the stored bytes from `input` and yields
    /// the plain bytes. It may stop reading `input` once the plain bytes
    /// end.
    ///
    /// # Errors
    ///
    /// Any error setting the decoder up.
    fn decoder<'r>(
        &self,
        input: Box<dyn BufRead + Send + 'r>,
    ) -> io::Result<Box<dyn Read + Send + 'r>>;

    /// Encodes all of `plain`, appending the stored bytes to `out`. The
    /// default runs [`Self::encoder`].
    ///
    /// # Errors
    ///
    /// Any error the encoder returns.
    fn encode(&self, plain: &[u8], out: &mut Vec<u8>) -> io::Result<()> {
        let mut encoder = self.encoder(Box::new(out))?;
        encoder.write_all(plain)?;
        encoder.finish()
    }

    /// Decodes all of `stored`, appending the plain bytes to `out`, which
    /// should come to `plain_size` bytes (the caller checks). The default
    /// runs [`Self::decoder`], reading at most one byte past `plain_size`.
    ///
    /// # Errors
    ///
    /// Any error the decoder returns.
    fn decode(&self, stored: &[u8], plain_size: u64, out: &mut Vec<u8>) -> io::Result<()> {
        let decoder = self.decoder(Box::new(stored))?;
        decoder
            .take(plain_size.saturating_add(1))
            .read_to_end(out)?;
        Ok(())
    }
}

/// A [`StreamCodec`]'s streaming encoder: a [`Write`] taking plain bytes,
/// that [`Self::finish`] completes.
pub trait EncodeWrite: Write + Send {
    /// Writes what the encoder still holds (a last block, a trailer) to its
    /// output and flushes it. Nothing is written after.
    ///
    /// # Errors
    ///
    /// Any error encoding or writing.
    fn finish(self: Box<Self>) -> io::Result<()>;
}

/// Whether `name` can name a custom codec: 1 to 16 bytes of UTF-8 (NUL
/// padding aside), not a built-in codec's name.
pub(crate) fn check_custom_name(name: CodecName) -> Result<()> {
    let valid = name
        .to_str()
        .is_some_and(|text| !text.is_empty() && Codec::builtin(text).is_none());
    if valid {
        Ok(())
    } else {
        Err(Error::Invalid(
            "a custom codec's name must be non-empty text and not a built-in codec's name",
        ))
    }
}

/// The custom codecs a container was opened with.
#[derive(Clone, Default)]
pub(crate) struct Codecs(Arc<[(CodecName, Arc<dyn StreamCodec>)]>);

impl fmt::Debug for Codecs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

impl Codecs {
    /// The registry of `codecs`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] if a name is not a valid custom name or two
    /// codecs share one.
    pub(crate) fn new(codecs: &[Arc<dyn StreamCodec>]) -> Result<Self> {
        let mut named = Vec::with_capacity(codecs.len());
        for codec in codecs {
            let name = codec.name();
            check_custom_name(name)?;
            if named.iter().any(|(other, _)| *other == name) {
                return Err(Error::Invalid("two codecs registered under one name"));
            }
            named.push((name, codec.clone()));
        }
        Ok(Self(named.into()))
    }

    /// The registered codecs, in order.
    pub(crate) fn list(&self) -> Vec<Arc<dyn StreamCodec>> {
        self.0.iter().map(|(_, codec)| codec.clone()).collect()
    }

    fn get(&self, name: CodecName) -> Option<&Arc<dyn StreamCodec>> {
        self.0
            .iter()
            .find(|(registered, _)| *registered == name)
            .map(|(_, codec)| codec)
    }

    /// The implementation to write with `codec`: `None` for a built-in.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] if `codec` is a custom codec not registered.
    pub(crate) fn for_write(&self, codec: Codec) -> Result<Option<&Arc<dyn StreamCodec>>> {
        match codec {
            Codec::Custom(name) => self.get(name).map(Some).ok_or(Error::Invalid(
                "custom codec not registered with Options::codec",
            )),
            _ => Ok(None),
        }
    }

    /// The implementation to read `codec` with: `None` for a built-in.
    ///
    /// # Errors
    ///
    /// [`Error::CodecUnavailable`] if `codec` is a custom codec not
    /// registered.
    pub(crate) fn for_read(&self, codec: Codec) -> Result<Option<&Arc<dyn StreamCodec>>> {
        match codec {
            Codec::Custom(name) => self
                .get(name)
                .map(Some)
                .ok_or(Error::CodecUnavailable(name)),
            _ => Ok(None),
        }
    }
}

/// A [`Write`] into a buffer another owner drains: the output of a custom
/// encoder that a [`StreamWriter`](crate::StreamWriter) moves into pages.
#[derive(Clone, Default)]
pub(crate) struct SharedBuf(Arc<std::sync::Mutex<Vec<u8>>>);

impl SharedBuf {
    /// Runs `f` on what was written since the last call, then empties it.
    pub(crate) fn drain(&self, f: impl FnOnce(&[u8]) -> Result<()>) -> Result<()> {
        let mut buf = self.0.lock()?;
        if buf.is_empty() {
            return Ok(());
        }
        let result = f(&buf);
        buf.clear();
        result
    }
}

impl Write for SharedBuf {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| io::Error::other(Error::Poisoned))?
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `stored` decoded with `codec` into a buffer of exactly `plain_size`
/// bytes.
pub(crate) fn decode_custom(
    codec: &dyn StreamCodec,
    stored: &[u8],
    plain_size: u64,
) -> Result<Vec<u8>> {
    let capacity = usize::try_from(plain_size).map_err(|_| Error::corrupt("stream size"))?;
    let mut plain = Vec::with_capacity(capacity);
    codec
        .decode(stored, plain_size, &mut plain)
        .map_err(|error| Error::corrupt(format!("stream failed to decode: {error}")))?;
    if plain.len() as u64 != plain_size {
        return Err(Error::corrupt("stream size mismatch"));
    }
    Ok(plain)
}

/// BLAKE3 of the plain bytes `stored` decodes to with `codec`, streamed
/// through its decoder.
pub(crate) fn plain_hash_custom(codec: &dyn StreamCodec, stored: &[u8]) -> Result<[u8; 32]> {
    let failed = |error: io::Error| Error::corrupt(format!("stream failed to decode: {error}"));
    let mut decoder = codec.decoder(Box::new(stored)).map_err(failed)?;
    let mut hasher = blake3::Hasher::new();
    io::copy(&mut decoder, &mut hasher).map_err(failed)?;
    Ok(*hasher.finalize().as_bytes())
}
