# Vault Schema v2

NaiVault schema v2 keeps the v1 image, caption, category, and join tables intact, then adds:

- `vault_metadata` key `schema_version` with unencrypted value `2`.
- `vault_metadata` key `backcompat_target` with unencrypted JSON-ish value `1` or `null`.
- `v2_image_metadata(image_id, metadata_json)` for encrypted zstd-compressed NovelAI generation metadata.
- `v2_captions` and `v2_image_captions` for the v2 caption/tag index used by gallery reads.
- Per-row `image_codec` and `thumbnail_codec` markers for transparent, crash-safe payload compression.

## Compatibility

v2 is backward-compatible with v1 vaults. If `schema_version` is missing, NaiVault treats the vault as schema v1 and can open and browse it without migrating.

v1 forward compatibility is now opt-in per vault:

- `backcompat_target = 1` means v2 also maintains the legacy `images.base_caption`, `images.charas_caption`, `captions`, and `image_captions` data expected by v1 readers.
- `backcompat_target = null` means v2 writes compact v2 metadata and v2 indexes only. During migration, NaiVault discards old legacy caption/base-caption payloads after backfilling them into v2 storage. The legacy image columns remain present because the v1 table shape requires them, but they are intentionally emptied and no longer a metadata source.

## Vault payload compression

Vault compression is configured through `vault_metadata`:

- `compression_algorithm` is `none`, `zstd`, or `zstd-max` and controls new image and thumbnail
  writes. `zstd-max` uses level 19 for the highest byte-exact savings at greater rewrite cost.
- `original_vault_size` records the vault file size immediately before its first compression rewrite.

The `images` table stores `image_codec`, `thumbnail_codec`, `image_original_size`, and
`thumbnail_original_size` per row. Per-row codecs keep partially rewritten vaults readable after an
interruption. Zstandard encoding happens before AES-GCM encryption; reads decrypt and then decode,
returning the exact bytes supplied to native storage. A compact SQLite index stores codecs and
payload sizes so queue selection and progress totals do not repeatedly read the image payload pages.
Existing vaults build this index once when opened. Rewrites run in batches in a dedicated Node
worker, publish cumulative progress, and `VACUUM` only after every row reaches the selected codec so
the final on-disk size reflects reclaimed SQLite pages. Each memory-budgeted batch is divided into
worker-sized chunks; decrypt, compression, and re-encryption run on a reusable Rust pool. The compression budget is capped at
eight active threads, drops to four or two row workers for larger payloads, and lets zstd-max use
native zstd workers when a short batch leaves CPU capacity idle. SQLite selection and transaction
writes remain serialized. SQLite temporary storage is disk-backed so final compaction can spill its
vault-sized working copy to disk instead of retaining it in RAM. This also applies when the selected
codec is unchanged and only compaction runs. Each completed chunk commits independently, and CPU work happens outside
the write transaction. A failure preserves earlier committed chunks. Reopen the vault and run the
same compression mode again to skip completed rows and continue; a corrupt payload still needs
repair before its row can be converted. If only one payload in a row needs conversion, the other
keeps its existing ciphertext instead of being recompressed. More frequent commits improve recovery
granularity but can add disk-sync overhead; this does not guarantee faster full-vault rewrites.

SQLite rolls back an interrupted write transaction when the vault is reopened. On macOS its
temporary compaction files are unlinked while open and reclaimed by the OS when the process exits.
Do not manually remove a vault's `-journal`, `-wal`, or `-shm` files: they may be needed for recovery.
Final compaction is atomic but must restart if interrupted; completed payload conversions remain
committed. The forced-process-termination regression verifies journal recovery, exact payload bytes,
and resuming from the last committed compression batch.

## Migration

Opening a v1 vault does not silently migrate it. The renderer shows a sidebar footer upgrade action; clicking it opens a dedicated migration page so the gallery is not active while the vault is being rewritten.

Choosing upgrade:

- Creates missing v2 tables if needed.
- Asks whether to keep v1 compatibility.
- Confirms before starting and disables the back button while migration is running.
- Closes the main-process native vault handle, opens the vault in a Node worker, and backfills `v2_image_metadata` plus the v2 caption index in batches.
- Reports real progress from the worker as `processed / total` migrated image counts.
- Writes `vault_metadata.schema_version = 2`.
- Writes `vault_metadata.backcompat_target = 1` when v1 compatibility is requested, otherwise `null`.
- For `backcompat_target = null`, clears legacy `images.base_caption`, `images.charas_caption`, `captions`, and `image_captions`, then vacuums the database so the discarded v1 metadata can reduce the final `.naivl` file size.
- Reopens the migrated vault in the main process, clears stale full-image and thumbnail caches, and repopulates the renderer gallery cache while showing actual cached thumbnail counts.

The migration page shows an alert while work is in progress. SQLite transactions protect schema
writes and `VACUUM` against process interruption; reopening recovers the last committed state.

Backfill is intentionally lossy for old images: v1 did not store the full NovelAI JSON or undesired content, so migration can only preserve the base and character captions that v1 already had. New v2 imports preserve full NovelAI metadata, including v4 per-character prompts, per-character undesired content, centers, sampler/settings, and raw extra fields.

## Storage And Performance

v2 keeps thumbnail/gallery reads small. Thumbnail pages read image ids, encrypted thumbnails, v2 caption indexes, and category links; they do not read or decrypt the legacy `images.base_caption` / `images.charas_caption` JSON columns, and full metadata is only decoded for explicit metadata requests or opt-in full-image requests.

To keep vault size similar or smaller, imported PNG metadata is stripped from the encrypted image payload and stored once in `v2_image_metadata` as compressed encrypted JSON. Full-image gallery reads skip this metadata blob; callers can opt in to reattaching the NovelAI `Comment` chunk when they need a PNG payload with metadata.

The v2 audit tests cover:

- Compressed metadata rows are smaller than raw JSON.
- Thumbnail page loading does not require metadata decode.
- PNG metadata can be stripped and reattached losslessly.
- v1 vaults remain readable and opt-in migratable.
- `backcompat_target = null` avoids duplicating v1 caption metadata for new v2-only writes.
