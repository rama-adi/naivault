//! Payload compression. Changing the algorithm rewrites each image's
//! streams copy-on-write, front of the file first into the lowest free
//! space, and compacts in the same pass (§8.1): no VACUUM, and every
//! committed batch survives an interruption.

use nvlhd::prelude::*;
use nvlhd::{Alloc, StreamOrder};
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
        Ok(Encoded::encode(plain, self.codec())?)
    }
}

struct Converted {
    id: String,
    image: Option<Encoded>,
    thumbnail: Option<Encoded>,
}

impl Vault {
    pub fn configured_compression(&self) -> Result<Algorithm> {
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
        let totals = self
            .c
            .streams()
            .named(IMAGE_STREAM)
            .named(THUMB_STREAM)
            .totals()?;
        Ok(CompressionConfig {
            algorithm: self.configured_compression()?.as_str(),
            original_vault_size,
            original_payload_bytes: totals.plain_bytes as i64,
            stored_payload_bytes: totals.stored_bytes as i64,
        })
    }

    /// Images with a payload not in `codec` yet.
    fn pending_compression_count(&self, codec: Codec) -> Result<u32> {
        let totals = self
            .c
            .streams()
            .named(IMAGE_STREAM)
            .named(THUMB_STREAM)
            .not_codec(codec)
            .totals()?;
        Ok(totals.objects as u32)
    }

    /// Up to `limit` images with a payload not in `codec` yet, with their
    /// stored payload bytes: front of the file first, so rewriting them
    /// into the lowest free space compacts as it goes.
    fn pending_compression_candidates(
        &self,
        codec: Codec,
        limit: usize,
    ) -> Result<Vec<(String, u64)>> {
        let mut ids = Vec::new();
        for name in [IMAGE_STREAM, THUMB_STREAM] {
            if ids.len() >= limit {
                break;
            }
            let streams = self
                .c
                .streams()
                .named(name)
                .not_codec(codec)
                .order(StreamOrder::Position)
                .limit(limit)
                .fetch()?;
            for entry in streams {
                if ids.len() < limit && !ids.contains(&entry.object) {
                    ids.push(entry.object);
                }
            }
        }
        ids.into_iter()
            .map(|id| {
                let mut bytes = 0;
                for name in [IMAGE_STREAM, THUMB_STREAM] {
                    if let Some(info) = self.c.stream(&id, name).info()? {
                        bytes += info.stored_size;
                    }
                }
                Ok((id.into_string(), bytes))
            })
            .collect()
    }

    /// Switches the vault to `algorithm` and recompresses up to `max_rows`
    /// images (bounded by `queue_byte_budget` stored bytes). The batch that
    /// finds nothing left compacts the file.
    pub fn compress_vault_batch(
        &mut self,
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
            tx.set_app_setting(COMPRESSION_KEY, target.as_str())?;
            if record_size && let Some(size) = original_vault_size {
                tx.set_app_setting(ORIGINAL_SIZE_KEY, size.to_string())?;
            }
            Ok(())
        })?;

        let codec = target.codec();
        let total = self.image_count()? as u32;
        let candidates = self.pending_compression_candidates(codec, max_rows)?;
        let budget = queue_byte_budget.max(1);
        let mut queued_bytes = 0_usize;
        let mut selected = Vec::new();
        for (pending, bytes) in candidates {
            let bytes = bytes as usize;
            if !selected.is_empty() && queued_bytes.saturating_add(bytes) > budget {
                break;
            }
            queued_bytes = queued_bytes.saturating_add(bytes);
            selected.push(pending);
        }
        let queued_items = selected.len() as u32;

        // Bound memory: convert and commit a small chunk at a time. Each worker
        // gets its own concurrent `VaultReader`, so encrypted page reads,
        // decryption, decompression, and recompression all run in parallel.
        let threads = rayon::current_num_threads().clamp(1, 8);
        for pending in selected.chunks(threads) {
            let worker_count = threads.min(pending.len());
            let per_worker = pending.len().div_ceil(worker_count);
            let mut jobs = Vec::with_capacity(worker_count);
            for slice in pending.chunks(per_worker) {
                jobs.push((self.reader()?, slice));
            }
            let converted = jobs
                .into_par_iter()
                .map(|(reader, slice)| {
                    let mut out = Vec::with_capacity(slice.len());
                    for item in slice {
                        let image = match reader.read_stream_encoded(item, IMAGE_STREAM)? {
                            Some(stored) if stored.codec() != codec => {
                                Some(target.encode(&stored.decode()?)?)
                            }
                            _ => None,
                        };
                        let thumbnail = match reader.read_stream_encoded(item, THUMB_STREAM)? {
                            Some(stored) if stored.codec() != codec => {
                                Some(target.encode(&stored.decode()?)?)
                            }
                            _ => None,
                        };
                        out.push(Converted {
                            id: item.clone(),
                            image,
                            thumbnail,
                        });
                    }
                    Ok(out)
                })
                .collect::<Result<Vec<_>>>()?;
            self.c.write(|tx| {
                for item in converted.iter().flatten() {
                    let id = ObjectId::new(&item.id);
                    if let Some(image) = &item.image {
                        tx.write_stream(id, IMAGE_STREAM)
                            .alloc(Alloc::Front)
                            .encoded(image)?;
                    }
                    if let Some(thumbnail) = &item.thumbnail {
                        tx.write_stream(id, THUMB_STREAM).encoded(thumbnail)?;
                    }
                }
                Ok(())
            })?;
        }

        let remaining = self.pending_compression_count(codec)?;
        let finalized = remaining == 0;
        if finalized {
            self.c.compact().run()?;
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
}
