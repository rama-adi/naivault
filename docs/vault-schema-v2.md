# Vault Schema v2

NaiVault schema v2 keeps the v1 image, caption, category, and join tables intact, then adds:

- `vault_metadata` key `schema_version` with unencrypted value `2`.
- `image_metadata(image_id, metadata_json)` for encrypted zstd-compressed NovelAI generation metadata.

## Compatibility

v2 is backward-compatible with v1 vaults. If `schema_version` is missing, NaiVault treats the vault as schema v1 and can open and browse it without migrating.

v1 is forward-compatible with v2 vaults because v2 keeps the v1 `images.base_caption`, `images.charas_caption`, `captions`, and `image_captions` storage. Older v1 readers can ignore `schema_version` and `image_metadata`.

## Migration

Opening a v1 vault does not silently migrate it. The renderer asks whether to keep v1 or upgrade to v2.

Choosing upgrade:

- Creates missing v2 tables if needed.
- Backfills `image_metadata` for existing images from v1 base and character captions.
- Writes `vault_metadata.schema_version = 2`.

Backfill is intentionally lossy for old images: v1 did not store the full NovelAI JSON or undesired content, so migration can only preserve the base and character captions that v1 already had. New v2 imports preserve full NovelAI metadata, including v4 per-character prompts, per-character undesired content, centers, sampler/settings, and raw extra fields.

## Storage And Performance

v2 keeps thumbnail/gallery reads small. Thumbnail pages read image ids, encrypted thumbnails, caption indexes, and category links; they do not read or decrypt the legacy `images.base_caption` / `images.charas_caption` JSON columns, and full metadata is only decoded for explicit metadata requests or opt-in full-image requests.

To keep vault size similar or smaller, imported PNG metadata is stripped from the encrypted image payload and stored once in `image_metadata` as compressed encrypted JSON. Full-image gallery reads skip this metadata blob; callers can opt in to reattaching the NovelAI `Comment` chunk when they need a PNG payload with metadata.

The v2 audit tests cover:

- Compressed metadata rows are smaller than raw JSON.
- Thumbnail page loading does not require metadata decode.
- PNG metadata can be stripped and reattached losslessly.
- v1 vaults remain readable and opt-in migratable.
