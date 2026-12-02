//! Payload compression. Changing the algorithm rewrites each image's
//! streams copy-on-write, front of the file first into the lowest free
//! space, and compacts in the same pass (§8.1): no VACUUM, and every
//! committed batch survives an interruption.

use nvlhd::{Alloc, Codec, Encoded};
use rayon::prelude::*;

use crate::error::StoreError;
use crate::records::{CompressionBatch, CompressionConfig};
use crate::vault::{COMPRESSION_KEY, IMAGE_STREAM, ORIGINAL_SIZE_KEY, Result, THUMB_STREAM, Vault};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    None,
    Zstd,
    ZstdMax,
}

impl Algorithm {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "none" => Ok(Self::None),
            "zstd" => Ok(Self::Zstd),
            "zstd-max" => Ok(Self::ZstdMax),
            _ => Err(StoreError::InvalidMetadata("unknown compression algorithm")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Zstd => "zstd",
            Self::ZstdMax => "zstd-max",
        }
    }

    pub fn codec(self) -> Codec {
        match self {
            Self::None => Codec::None,
            Self::Zstd => Codec::Zstd,
            Self::ZstdMax => Codec::ZstdMax,
        }
    }

    /// Encodes with exactly this codec (even when zstd does not shrink the
    /// payload), so a stream's codec says which algorithm processed it.
    pub fn encode(self, plain: &[u8]) -> Result<Encoded> {
        let Some(level) = self.codec().level() else {
            return Ok(Encoded::raw(plain.to_vec()));
        };
        let bytes = zstd::bulk::compress(plain, level)
            .map_err(|_| StoreError::InvalidMetadata("compression failed"))?;
        Ok(Encoded::stored(bytes, self.codec(), plain.len() as u64)?)
    }
}

/// An image whose streams are not in the target codec yet.
struct Pending {
    id: String,
    first_page: Option<u64>,
}

struct Converted {
    id: String,
    first_page: Option<u64>,
    image: Option<Encoded>,
    thumbnail: Option<Encoded>,
}

const STREAMS: &str = "('image', 'thumb')";

impl Vault {
    pub(crate) fn configured_compression(&self) -> Result<Algorithm> {
        match self.setting(COMPRESSION_KEY)? {
            None => Ok(Algorithm::None),
            Some(value) => Algorithm::parse(&value),
        }
    }

    pub fn compression_config(&self) -> Result<CompressionConfig> {
        let original_vault_size = self
            .setting(ORIGINAL_SIZE_KEY)?
            .map(|value| {
                value
                    .parse::<i64>()
                    .map_err(|_| StoreError::InvalidMetadata("original vault size parse"))
            })
            .transpose()?;
        let sums = self.c.raw_query(
            &format!(
                "SELECT COALESCE(SUM(plain_size), 0), COALESCE(SUM(stored_size), 0)
                 FROM nvlhd_streams WHERE name IN {STREAMS}"
            ),
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )?;
        let (original, stored) = sums.first().copied().unwrap_or((0, 0));
        Ok(CompressionConfig {
            algorithm: self.configured_compression()?.as_str(),
            original_vault_size,
            original_payload_bytes: original.max(0),
            stored_payload_bytes: stored.max(0),
        })
    }

    fn pending_compression(
        &self,
        codec: Codec,
        limit: usize,
    ) -> Result<(u32, Vec<(Pending, i64)>)> {
        let remaining = self.c.raw_query(
            &format!(
                "SELECT COUNT(DISTINCT oid) FROM nvlhd_streams
                 WHERE name IN {STREAMS} AND codec != ?1"
            ),
            [codec.code()],
            |row| row.get::<_, i64>(0),
        )?;
        let rows = self.c.raw_query(
            &format!(
                "SELECT o.id,
                        (SELECT e.start_page FROM nvlhd_streams i
                         JOIN nvlhd_extents e ON e.sid = i.sid
                         WHERE i.oid = p.oid AND i.name = 'image' AND e.logical_page = 0),
                        (SELECT SUM(s.stored_size) FROM nvlhd_streams s
                         WHERE s.oid = p.oid AND s.name IN {STREAMS})
                 FROM (SELECT DISTINCT oid FROM nvlhd_streams
                       WHERE name IN {STREAMS} AND codec != ?1) p
                 JOIN nvlhd_objects o ON o.oid = p.oid
                 ORDER BY 2 IS NULL, 2, 1
                 LIMIT ?2"
            ),
            [codec.code(), limit.clamp(1, i64::MAX as usize) as i64],
            |row| {
                Ok((
                    Pending {
                        id: row.get(0)?,
                        first_page: row.get::<_, Option<i64>>(1)?.map(|page| page as u64),
                    },
                    row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                ))
            },
        )?;
        Ok((remaining.first().copied().unwrap_or(0) as u32, rows))
    }

    /// Switches the vault to `algorithm` and recompresses up to `max_rows`
    /// images (bounded by `queue_byte_budget` stored bytes). The batch that
    /// finds nothing left compacts the file.
    pub fn compress_vault_batch(
        &self,
        algorithm: &str,
        original_vault_size: Option<i64>,
        max_rows: usize,
        queue_byte_budget: usize,
    ) -> Result<CompressionBatch> {
        let target = Algorithm::parse(algorithm)?;
        let record_size = target != Algorithm::None
            && original_vault_size.is_some_and(|size| size >= 0)
            && self.setting(ORIGINAL_SIZE_KEY)?.is_none();
        self.c.write(|tx| {
            // Published first: imports between batches use the new codec.
            tx.set_app_setting(COMPRESSION_KEY, target.as_str().as_bytes())?;
            if record_size && let Some(size) = original_vault_size {
                tx.set_app_setting(ORIGINAL_SIZE_KEY, size.to_string().as_bytes())?;
            }
            Ok(())
        })?;

        let codec = target.codec();
        let total = self.c.object_count()? as u32;
        let (_, candidates) = self.pending_compression(codec, max_rows)?;
        let budget = queue_byte_budget.max(1);
        let mut queued_bytes = 0_usize;
        let mut selected = Vec::new();
        for (pending, bytes) in candidates {
            let bytes = bytes.max(0) as usize;
            if !selected.is_empty() && queued_bytes.saturating_add(bytes) > budget {
                break;
            }
            queued_bytes = queued_bytes.saturating_add(bytes);
            selected.push(pending);
        }
        let queued_items = selected.len() as u32;

        // Bound memory: convert and commit a few images at a time. Reads
        // run here (the container is single-threaded); decoding and
        // encoding run on the pool.
        let chunk = rayon::current_num_threads().clamp(1, 8);
        for pending in selected.chunks(chunk) {
            let mut loaded = Vec::with_capacity(pending.len());
            for item in pending {
                loaded.push((
                    item,
                    self.stored_unless(item, IMAGE_STREAM, codec)?,
                    self.stored_unless(item, THUMB_STREAM, codec)?,
                ));
            }
            let converted = loaded
                .into_par_iter()
                .map(|(item, image, thumbnail)| {
                    Ok(Converted {
                        id: item.id.clone(),
                        first_page: item.first_page,
                        image: image
                            .map(|stored| target.encode(&stored.decode()?))
                            .transpose()?,
                        thumbnail: thumbnail
                            .map(|stored| target.encode(&stored.decode()?))
                            .transpose()?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            self.c.write(|tx| {
                for item in &converted {
                    if let Some(image) = &item.image {
                        let policy = item.first_page.map_or(Alloc::BestFit, Alloc::LowestBelow);
                        tx.put_stream_with(&item.id, IMAGE_STREAM, image, policy)?;
                    }
                    if let Some(thumbnail) = &item.thumbnail {
                        tx.put_stream(&item.id, THUMB_STREAM, thumbnail)?;
                    }
                }
                Ok(())
            })?;
        }

        let (remaining, _) = self.pending_compression(codec, 1)?;
        let finalized = remaining == 0;
        if finalized {
            self.c.compact(|_| {})?;
        }
        Ok(CompressionBatch {
            processed: total.saturating_sub(remaining),
            remaining,
            total,
            finalized,
            queued_items,
            queued_bytes: queued_bytes as i64,
        })
    }

    /// A stream's stored bytes, unless it is missing or already `codec`.
    fn stored_unless(&self, item: &Pending, name: &str, codec: Codec) -> Result<Option<Encoded>> {
        match self.c.stream_info(&item.id, name)? {
            Some(info) if info.codec != codec => {
                Ok(Some(self.c.read_stream_encoded(&item.id, name)?))
            }
            _ => Ok(None),
        }
    }
}
