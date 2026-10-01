use super::crypto_helpers::VaultCipher;
use super::*;
use rayon::prelude::*;
use std::cell::RefCell;
use std::sync::OnceLock;

const COMPRESSION_ALGORITHM_KEY: &str = "compression_algorithm";
const ORIGINAL_VAULT_SIZE_KEY: &str = "original_vault_size";
const ZSTD_LEVEL: i32 = 3;
const ZSTD_MAX_LEVEL: i32 = 19;
const MAX_COMPRESSION_WORKERS: usize = 8;
const MEDIUM_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
const LARGE_PAYLOAD_BYTES: usize = 32 * 1024 * 1024;
static COMPRESSION_POOL: OnceLock<Result<rayon::ThreadPool, ()>> = OnceLock::new();

thread_local! {
    // Reusing CCtx allocations matters at level 19 and keeps their memory
    // bounded by the fixed worker pool instead of rebuilding twice per row.
    static ZSTD_COMPRESSOR: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
    static ZSTD_MAX_COMPRESSOR: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
}

struct ConvertedPayloads {
    encrypted_image: Vec<u8>,
    encrypted_thumbnail: Vec<u8>,
    image_original_size: i64,
    thumbnail_original_size: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompressionAlgorithm {
    None,
    Zstd,
    ZstdMax,
}

impl CompressionAlgorithm {
    pub(super) fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "none" => Ok(Self::None),
            "zstd" => Ok(Self::Zstd),
            "zstd-max" => Ok(Self::ZstdMax),
            _ => Err(StoreError::InvalidMetadata("unknown compression algorithm")),
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Zstd => "zstd",
            Self::ZstdMax => "zstd-max",
        }
    }

    pub(super) fn codec(self) -> i64 {
        match self {
            Self::None => 0,
            Self::Zstd => 1,
            Self::ZstdMax => 2,
        }
    }

    fn from_codec(codec: i64) -> Result<Self, StoreError> {
        match codec {
            0 => Ok(Self::None),
            1 => Ok(Self::Zstd),
            2 => Ok(Self::ZstdMax),
            _ => Err(StoreError::InvalidMetadata(
                "unknown image compression codec",
            )),
        }
    }
}

impl VaultStore {
    pub(super) fn configured_compression(&self) -> Result<CompressionAlgorithm, StoreError> {
        let Some(raw) = get_meta(&self.conn, COMPRESSION_ALGORITHM_KEY)? else {
            return Ok(CompressionAlgorithm::None);
        };
        let value = std::str::from_utf8(&raw)
            .map_err(|_| StoreError::InvalidMetadata("compression algorithm utf8"))?;
        CompressionAlgorithm::parse(value)
    }

    pub(super) fn encode_payload(
        &self,
        bytes: &[u8],
        algorithm: CompressionAlgorithm,
    ) -> Result<Vec<u8>, StoreError> {
        encode_payload(bytes, algorithm)
    }

    pub(super) fn decrypt_payload(
        &self,
        encrypted: Vec<u8>,
        codec: i64,
    ) -> Result<Vec<u8>, StoreError> {
        decrypt_payload(&self.cipher, encrypted, codec)
    }

    pub fn compression_config(&self) -> Result<CompressionConfig, StoreError> {
        let algorithm = self.configured_compression()?.as_str();
        let original_vault_size = get_meta(&self.conn, ORIGINAL_VAULT_SIZE_KEY)?
            .map(|raw| {
                let text = std::str::from_utf8(&raw)
                    .map_err(|_| StoreError::InvalidMetadata("original vault size utf8"))?;
                text.parse::<i64>()
                    .map_err(|_| StoreError::InvalidMetadata("original vault size parse"))
            })
            .transpose()?;
        let (original_payload_bytes, stored_payload_bytes): (i64, i64) = self.conn.query_row(
            "SELECT
                COALESCE(SUM(COALESCE(image_original_size, MAX(length(image) - 28, 0))
                    + COALESCE(thumbnail_original_size, MAX(length(thumbnail) - 28, 0))), 0),
                COALESCE(SUM(MAX(length(image) - 28, 0)
                    + MAX(length(thumbnail) - 28, 0)), 0)
             FROM images INDEXED BY idx_images_compression_stats",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(CompressionConfig {
            algorithm,
            original_vault_size,
            original_payload_bytes: original_payload_bytes.max(0),
            stored_payload_bytes: stored_payload_bytes.max(0),
        })
    }

    pub fn compress_vault_batch(
        &self,
        algorithm: &str,
        original_vault_size: Option<i64>,
        max_rows: usize,
        queue_byte_budget: usize,
    ) -> Result<CompressionBatch, StoreError> {
        let target = CompressionAlgorithm::parse(algorithm)?;
        // Row codecs make publishing the target up front crash-safe and ensure
        // imports arriving between batches immediately use the selected codec.
        set_meta(
            &self.conn,
            COMPRESSION_ALGORITHM_KEY,
            target.as_str().as_bytes(),
        )?;
        if target != CompressionAlgorithm::None
            && let Some(size) = original_vault_size.filter(|size| *size >= 0)
            && get_meta(&self.conn, ORIGINAL_VAULT_SIZE_KEY)?.is_none()
        {
            set_meta(
                &self.conn,
                ORIGINAL_VAULT_SIZE_KEY,
                size.to_string().as_bytes(),
            )?;
        }

        let target_codec = target.codec();
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))?;
        let mut stmt = self.conn.prepare(
            "SELECT rowid, length(image) + length(thumbnail)
             FROM images INDEXED BY idx_images_compression_stats
             WHERE image_codec != ?1 OR thumbnail_codec != ?1
             ORDER BY rowid
             LIMIT ?2",
        )?;
        let candidates = stmt.query_map(
            params![target_codec, max_rows.clamp(1, i64::MAX as usize) as i64],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )?;
        let mut selected = Vec::new();
        let mut queued_bytes = 0usize;
        let queue_byte_budget = queue_byte_budget.max(1);
        for candidate in candidates {
            let candidate = candidate?;
            let row_bytes = candidate.1.max(0) as usize;
            if !selected.is_empty() && queued_bytes.saturating_add(row_bytes) > queue_byte_budget {
                break;
            }
            queued_bytes = queued_bytes.saturating_add(row_bytes);
            selected.push(candidate);
        }
        drop(stmt);

        let mut load = self.conn.prepare_cached(
            "SELECT id, image, thumbnail, image_codec, thumbnail_codec,
                    COALESCE(image_original_size, MAX(length(image) - 28, 0))
                        + COALESCE(thumbnail_original_size, MAX(length(thumbnail) - 28, 0))
                 FROM images WHERE rowid = ?1",
        )?;
        let mut pending = Vec::with_capacity(selected.len());
        for (rowid, _) in selected {
            let row = load.query_row(params![rowid], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            pending.push(row);
        }
        drop(load);
        let queued_items = pending.len() as u32;

        let pool = compression_pool()?;
        let largest_row = pending
            .iter()
            .map(|(_, _, _, _, _, original_size)| (*original_size).max(0) as usize)
            .max()
            .unwrap_or(0);
        let worker_count = adaptive_worker_count(pool.current_num_threads(), largest_row);
        let cipher = &self.cipher;
        for chunk in pending.chunks(worker_count) {
            let zstd_workers =
                internal_zstd_workers(pool.current_num_threads(), chunk.len(), largest_row, target);
            // Bound converted data to one worker-sized chunk. The original
            // encrypted batch remains resident, while decoded/encoded/output
            // buffers exist for at most one worker-sized chunk.
            let converted = pool.install(|| {
                chunk
                    .par_iter()
                    .map(
                        |(
                            _,
                            encrypted_image,
                            encrypted_thumbnail,
                            image_codec,
                            thumbnail_codec,
                            _,
                        )| {
                            convert_payloads(
                                cipher,
                                encrypted_image,
                                encrypted_thumbnail,
                                *image_codec,
                                *thumbnail_codec,
                                target,
                                zstd_workers,
                            )
                        },
                    )
                    .collect::<Result<Vec<_>, StoreError>>()
            })?;
            // Commit each completed chunk so a later conversion error or process
            // interruption does not discard earlier work. Compression runs outside
            // the write transaction to keep SQLite locks short.
            let tx = self.conn.unchecked_transaction()?;
            let mut update = tx.prepare_cached(
                "UPDATE images
                     SET image = ?1, thumbnail = ?2, image_codec = ?3, thumbnail_codec = ?3,
                         image_original_size = ?4, thumbnail_original_size = ?5
                     WHERE id = ?6",
            )?;
            for (row, converted) in chunk.iter().zip(converted) {
                update.execute(params![
                    converted.encrypted_image,
                    converted.encrypted_thumbnail,
                    target_codec,
                    converted.image_original_size,
                    converted.thumbnail_original_size,
                    row.0
                ])?;
            }
            drop(update);
            tx.commit()?;
        }
        // The final batch may be hundreds of megabytes. Release its encrypted
        // input queue before SQLite allocates memory for the final VACUUM.
        drop(pending);

        let remaining: i64 = self.conn.query_row(
            "SELECT COUNT(*)
             FROM images INDEXED BY idx_images_compression_stats
             WHERE image_codec != ?1 OR thumbnail_codec != ?1",
            params![target_codec],
            |row| row.get(0),
        )?;
        let finalized = remaining == 0;
        if finalized {
            // VACUUM may renumber caption rowids, which order the link index.
            self.invalidate_link_index();
            self.conn.execute_batch("VACUUM")?;
            // In WAL mode VACUUM's output sits in the WAL until checkpointed;
            // fold it into the main file so its size is the compacted size.
            journal::checkpoint_truncate(&self.conn);
        }
        Ok(CompressionBatch {
            processed: total.saturating_sub(remaining).max(0) as u32,
            remaining: remaining.max(0) as u32,
            total: total.max(0) as u32,
            finalized,
            queued_items,
            queued_bytes: queued_bytes.min(i64::MAX as usize) as i64,
        })
    }
}

pub(super) fn compression_worker_count(available_workers: usize) -> usize {
    available_workers.clamp(1, MAX_COMPRESSION_WORKERS)
}

pub(super) fn adaptive_worker_count(pool_workers: usize, largest_row_bytes: usize) -> usize {
    let payload_cap = if largest_row_bytes <= MEDIUM_PAYLOAD_BYTES {
        MAX_COMPRESSION_WORKERS
    } else if largest_row_bytes <= LARGE_PAYLOAD_BYTES {
        4
    } else {
        2
    };
    pool_workers.max(1).min(payload_cap)
}

pub(super) fn internal_zstd_workers(
    pool_workers: usize,
    concurrent_rows: usize,
    largest_row_bytes: usize,
    target: CompressionAlgorithm,
) -> u32 {
    if target != CompressionAlgorithm::ZstdMax || largest_row_bytes > LARGE_PAYLOAD_BYTES {
        return 0;
    }
    let memory_cap = if largest_row_bytes <= MEDIUM_PAYLOAD_BYTES {
        3
    } else {
        1
    };
    pool_workers
        .max(1)
        .checked_div(concurrent_rows.max(1))
        .unwrap_or(1)
        .saturating_sub(1)
        .min(memory_cap) as u32
}

fn compression_pool() -> Result<&'static rayon::ThreadPool, StoreError> {
    COMPRESSION_POOL
        .get_or_init(|| {
            let available_workers = std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1);
            rayon::ThreadPoolBuilder::new()
                .num_threads(compression_worker_count(available_workers))
                .thread_name(|index| format!("naivault-compress-{index}"))
                .build()
                .map_err(|_| ())
        })
        .as_ref()
        .map_err(|_| StoreError::InvalidMetadata("compression worker pool"))
}

fn encode_payload(bytes: &[u8], algorithm: CompressionAlgorithm) -> Result<Vec<u8>, StoreError> {
    compress_payload(bytes, algorithm, 0)
}

fn compress_with_cached_context(
    key: &'static std::thread::LocalKey<RefCell<Option<zstd::bulk::Compressor<'static>>>>,
    bytes: &[u8],
    level: i32,
    workers: u32,
) -> Result<Vec<u8>, StoreError> {
    key.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(
                zstd::bulk::Compressor::new(level)
                    .map_err(|_| StoreError::InvalidMetadata("payload compressor"))?,
            );
        }
        let compressor = slot
            .as_mut()
            .ok_or(StoreError::InvalidMetadata("payload compressor"))?;
        compressor
            .multithread(workers)
            .map_err(|_| StoreError::InvalidMetadata("payload compressor workers"))?;
        compressor
            .compress(bytes)
            .map_err(|_| StoreError::InvalidMetadata("payload compress"))
    })
}

/// Decrypts a stored image/thumbnail payload in place and undoes its codec.
pub(super) fn decrypt_payload(
    cipher: &VaultCipher,
    encrypted: Vec<u8>,
    codec: i64,
) -> Result<Vec<u8>, StoreError> {
    let encoded = cipher.decrypt_owned(encrypted)?;
    match CompressionAlgorithm::from_codec(codec)? {
        CompressionAlgorithm::None => Ok(encoded),
        CompressionAlgorithm::Zstd | CompressionAlgorithm::ZstdMax => {
            decode_payload(&encoded, codec)
        }
    }
}

fn decode_payload(bytes: &[u8], codec: i64) -> Result<Vec<u8>, StoreError> {
    match CompressionAlgorithm::from_codec(codec)? {
        CompressionAlgorithm::None => Ok(bytes.to_vec()),
        CompressionAlgorithm::Zstd | CompressionAlgorithm::ZstdMax => {
            zstd::decode_all(bytes).map_err(|_| StoreError::InvalidMetadata("payload decompress"))
        }
    }
}

fn compress_payload(
    bytes: &[u8],
    algorithm: CompressionAlgorithm,
    zstd_workers: u32,
) -> Result<Vec<u8>, StoreError> {
    match algorithm {
        CompressionAlgorithm::None => Ok(bytes.to_vec()),
        CompressionAlgorithm::Zstd => {
            compress_with_cached_context(&ZSTD_COMPRESSOR, bytes, ZSTD_LEVEL, 0)
        }
        CompressionAlgorithm::ZstdMax => {
            compress_with_cached_context(&ZSTD_MAX_COMPRESSOR, bytes, ZSTD_MAX_LEVEL, zstd_workers)
        }
    }
}

fn convert_payloads(
    cipher: &VaultCipher,
    encrypted_image: &[u8],
    encrypted_thumbnail: &[u8],
    image_codec: i64,
    thumbnail_codec: i64,
    target: CompressionAlgorithm,
    zstd_workers: u32,
) -> Result<ConvertedPayloads, StoreError> {
    let (encrypted_image, image_original_size) =
        convert_payload(cipher, encrypted_image, image_codec, target, zstd_workers)?;
    let (encrypted_thumbnail, thumbnail_original_size) =
        convert_payload(cipher, encrypted_thumbnail, thumbnail_codec, target, 0)?;
    Ok(ConvertedPayloads {
        encrypted_image,
        encrypted_thumbnail,
        image_original_size,
        thumbnail_original_size,
    })
}

fn convert_payload(
    cipher: &VaultCipher,
    encrypted: &[u8],
    codec: i64,
    target: CompressionAlgorithm,
    zstd_workers: u32,
) -> Result<(Vec<u8>, i64), StoreError> {
    let encoded = cipher.decrypt(encrypted)?;
    let plain = match CompressionAlgorithm::from_codec(codec)? {
        CompressionAlgorithm::None => encoded,
        CompressionAlgorithm::Zstd | CompressionAlgorithm::ZstdMax => {
            zstd::decode_all(encoded.as_slice())
                .map_err(|_| StoreError::InvalidMetadata("payload decompress"))?
        }
    };
    let original_size = plain.len() as i64;
    // Mixed-codec rows can already have one payload in the requested format.
    // Still decode it to authenticate the bytes and recover its original size,
    // but avoid another expensive compression pass and preserve its ciphertext.
    if codec == target.codec() {
        return Ok((encrypted.to_vec(), original_size));
    }
    let target_payload = if target == CompressionAlgorithm::None {
        plain
    } else {
        compress_payload(&plain, target, zstd_workers)?
    };
    Ok((cipher.encrypt(&target_payload)?, original_size))
}
