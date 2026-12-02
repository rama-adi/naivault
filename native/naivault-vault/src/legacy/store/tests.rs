use super::*;

const TEST_QUEUE_BUDGET: usize = 512 * 1024 * 1024;

/// Every image (newest first), or one category's: the server's gallery path,
/// a summary page and then one thumbnail read per tile.
fn gallery_thumbnails(store: &VaultStore, category_id: Option<&str>) -> Vec<(String, Vec<u8>)> {
    let filter = ThumbnailSummaryFilter {
        min_created_at: None,
        sort: ThumbnailSummarySort::Newest,
        category_mode: ThumbnailSummaryCategoryMode::Any,
        category_ids: Vec::new(),
        caption_type: None,
        caption_text: None,
        search: None,
    };
    let page = store
        .load_filtered_thumbnail_summary(&filter, 1000, 0, category_id)
        .expect("summary page");
    assert_eq!(page.total, page.items.len(), "one page holds every row");
    page.items
        .into_iter()
        .map(|item| {
            let thumbnail = store
                .load_thumbnail(&item.id)
                .expect("thumbnail read")
                .expect("every image has a thumbnail");
            (item.id, thumbnail)
        })
        .collect()
}

fn sample_metadata() -> String {
    serde_json::json!({
        "prompt": "unused fallback",
        "prompt_structure": {
            "caption": {
                "base_caption": "A Cat,  Blue Sky,   soft light",
                "char_captions": [
                    { "char_caption": "cat ears, white dress" },
                    { "char_caption": "sword, blue sky" }
                ]
            }
        }
    })
    .to_string()
}

fn sample_v2_metadata() -> String {
    serde_json::json!({
            "prompt": "2boys, park, ice cream cart",
            "uc": "blurry, lowres",
            "steps": 23,
            "height": 1216,
            "width": 832,
            "scale": 5,
            "seed": 1799647653_u64,
            "sampler": "k_euler_ancestral",
            "v4_prompt": {
                "caption": {
                    "base_caption": "2boys, park, ice cream cart",
                    "char_captions": [
                        { "char_caption": "kagamine len, mutual#hand holding", "centers": [{ "x": 0.5, "y": 0.5 }] },
                        { "char_caption": "kaito (vocaloid), holding ice cream, mutual#hand holding", "centers": [{ "x": 0.7, "y": 0.5 }] }
                    ]
                },
                "use_coords": false,
                "use_order": true,
                "legacy_uc": false
            },
            "v4_negative_prompt": {
                "caption": {
                    "base_caption": "blurry, lowres",
                    "char_captions": [
                        { "char_caption": "bad hands", "centers": [{ "x": 0.5, "y": 0.5 }] },
                        { "char_caption": "melted ice cream", "centers": [{ "x": 0.7, "y": 0.5 }] }
                    ]
                },
                "use_coords": false,
                "use_order": false,
                "legacy_uc": false
            }
        })
        .to_string()
}

fn metadata_with_prompt(prompt: &str) -> String {
    serde_json::json!({ "prompt": prompt }).to_string()
}

fn cross_type_metadata() -> String {
    serde_json::json!({
        "prompt": "same tag",
        "uc": "same tag",
        "v4_prompt": {
            "caption": {
                "base_caption": "same tag",
                "char_captions": [{ "char_caption": "same tag" }]
            }
        },
        "v4_negative_prompt": {
            "caption": {
                "base_caption": "same tag",
                "char_captions": [{ "char_caption": "same tag" }]
            }
        }
    })
    .to_string()
}

#[test]
fn schema_marks_created_at_backfill_complete() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    crate::legacy::schema::initialize_schema(&conn).expect("initialize schema");

    assert_eq!(
        crate::legacy::schema::get_meta(&conn, "created_at_backfill_v1").expect("read marker"),
        Some(b"1".to_vec())
    );
}

#[test]
fn compression_scans_use_the_payload_free_covering_index() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    crate::legacy::schema::initialize_schema(&conn).expect("initialize schema");
    let images_root: i64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE type = 'table' AND name = 'images'",
            [],
            |row| row.get(0),
        )
        .expect("images root page");

    for query in [
        format!(
            "SELECT COUNT(*) FROM ({})",
            compression::PENDING_COMPRESSION_ROWIDS.replace("?1", "1")
        ),
        compression::PAYLOAD_STATS.to_string(),
        format!(
            "{} ORDER BY rowid LIMIT 100",
            compression::PENDING_COMPRESSION_ROWIDS.replace("?1", "1")
        ),
    ] {
        let plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .expect("prepare query plan")
            .query_map([], |row| row.get::<_, String>(3))
            .expect("query plan")
            .collect::<Result<Vec<_>, _>>()
            .expect("read query plan")
            .join(" ");
        assert!(
            plan.contains("USING INDEX idx_images_compression_stats")
                || plan.contains("USING COVERING INDEX idx_images_compression_stats"),
            "query should avoid scanning payload table pages: {plan}"
        );

        let ops = conn
            .prepare(&format!("EXPLAIN {query}"))
            .expect("prepare bytecode")
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .expect("query bytecode")
            .collect::<Result<Vec<_>, _>>()
            .expect("read bytecode");
        let images_cursors = ops
            .iter()
            .filter(|(opcode, _, root)| opcode == "OpenRead" && *root == images_root)
            .map(|(_, cursor, _)| *cursor)
            .collect::<Vec<_>>();
        let table_column_reads = ops
            .iter()
            .filter(|(opcode, cursor, _)| opcode == "Column" && images_cursors.contains(cursor))
            .count();
        assert_eq!(
            table_column_reads, 0,
            "compression scans must read metadata from the index without loading images rows: {query} {ops:?}"
        );
    }
}

#[test]
fn compression_is_batched_cumulative_and_roundtrips_exact_bytes() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    let image = vec![0x5a; 16 * 1024];
    let thumbnail = (0..4096)
        .map(|index| (index % 17) as u8)
        .collect::<Vec<_>>();

    for index in 0..3 {
        store
            .insert_image(ImageInput {
                id: Some(&format!("compressed-{index}")),
                metadata_comment_json: &sample_metadata(),
                image_type: "image/png",
                image_bytes: &image,
                thumbnail_bytes: &thumbnail,
                created_at: Some(index + 1),
            })
            .expect("insert image");
    }

    let first = store
        .compress_vault_batch("zstd", Some(123_456), 1, TEST_QUEUE_BUDGET)
        .expect("first compression batch");
    assert_eq!((first.processed, first.remaining, first.total), (1, 2, 3));
    assert!(!first.finalized);
    assert_eq!(
        store
            .compression_config()
            .expect("partial config")
            .algorithm,
        "zstd",
        "the target is safe to publish early because every row carries its own codec"
    );

    let second = store
        .compress_vault_batch("zstd", Some(999_999), 1, TEST_QUEUE_BUDGET)
        .expect("second compression batch");
    assert_eq!(
        (second.processed, second.remaining, second.total),
        (2, 1, 3)
    );
    assert!(!second.finalized);

    let final_batch = store
        .compress_vault_batch("zstd", None, 1, TEST_QUEUE_BUDGET)
        .expect("final compression batch");
    assert_eq!(
        (
            final_batch.processed,
            final_batch.remaining,
            final_batch.total
        ),
        (3, 0, 3)
    );
    assert!(final_batch.finalized);

    let config = store.compression_config().expect("compression config");
    assert_eq!(config.algorithm, "zstd");
    assert_eq!(config.original_vault_size, Some(123_456));
    assert_eq!(
        config.original_payload_bytes,
        ((image.len() + thumbnail.len()) * 3) as i64
    );
    assert!(config.stored_payload_bytes < config.original_payload_bytes);

    let (_, loaded_image, _) = store
        .load_full_image_bytes("compressed-1")
        .expect("load compressed image");
    assert_eq!(loaded_image, image);
    let thumbnails = gallery_thumbnails(&store, None);
    assert_eq!(thumbnails.len(), 3);
    assert!(thumbnails.iter().all(|(_, loaded)| *loaded == thumbnail));
}

fn insert_queue_test_images(store: &VaultStore, image_sizes: &[usize]) {
    for (index, image_size) in image_sizes.iter().copied().enumerate() {
        store
            .insert_image(ImageInput {
                id: Some(&format!("queued-{index}")),
                metadata_comment_json: &sample_metadata(),
                image_type: "application/octet-stream",
                image_bytes: &vec![index as u8 + 1; image_size],
                thumbnail_bytes: &[0x80 + index as u8; 128],
                created_at: Some(index as i64 + 1),
            })
            .expect("insert queue test image");
    }
}

fn queued_row_sizes(store: &VaultStore) -> Vec<usize> {
    let mut stmt = store
        .conn
        .prepare(
            "SELECT length(i.image) + length(i.thumbnail) + COALESCE(length(t.thumbnail), 0)
             FROM images i LEFT JOIN image_thumbnails t ON t.image_id = i.id
             ORDER BY i.rowid",
        )
        .expect("prepare queued row size query");
    stmt.query_map([], |row| row.get::<_, i64>(0))
        .expect("query queued row sizes")
        .map(|size| size.expect("read queued row size") as usize)
        .collect()
}

fn image_codecs_in_rowid_order(store: &VaultStore) -> Vec<i64> {
    let mut stmt = store
        .conn
        .prepare("SELECT image_codec FROM images ORDER BY rowid")
        .expect("prepare codec query");
    stmt.query_map([], |row| row.get::<_, i64>(0))
        .expect("query codecs")
        .map(|codec| codec.expect("read codec"))
        .collect()
}

#[test]
fn compression_queue_fills_in_rowid_order_without_exceeding_its_byte_budget() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    insert_queue_test_images(&store, &[1024, 2048, 4096]);
    let row_sizes = queued_row_sizes(&store);
    let budget = row_sizes[0] + row_sizes[1];

    let batch = store
        .compress_vault_batch("zstd", Some(10_000), 10, budget)
        .expect("compress byte-budgeted queue");

    assert_eq!(batch.queued_items, 2);
    assert_eq!(batch.queued_bytes, budget as i64);
    assert_eq!((batch.processed, batch.remaining, batch.total), (2, 1, 3));
    assert_eq!(image_codecs_in_rowid_order(&store), vec![1, 1, 0]);
}

#[test]
fn compression_queue_always_accepts_one_row_larger_than_its_byte_budget() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    insert_queue_test_images(&store, &[4096, 1024]);
    let first_row_size = queued_row_sizes(&store)[0];

    let batch = store
        .compress_vault_batch("zstd", Some(10_000), 10, first_row_size - 1)
        .expect("compress oversized first queued row");

    assert_eq!(batch.queued_items, 1);
    assert_eq!(batch.queued_bytes, first_row_size as i64);
    assert_eq!((batch.processed, batch.remaining, batch.total), (1, 1, 2));
    assert_eq!(image_codecs_in_rowid_order(&store), vec![1, 0]);
}

#[test]
fn compression_queue_respects_the_row_cap_when_memory_budget_has_room() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    insert_queue_test_images(&store, &[1024, 2048, 4096]);
    let row_sizes = queued_row_sizes(&store);

    let batch = store
        .compress_vault_batch("zstd", Some(10_000), 2, TEST_QUEUE_BUDGET)
        .expect("compress row-capped queue");

    assert_eq!(batch.queued_items, 2);
    assert_eq!(batch.queued_bytes, (row_sizes[0] + row_sizes[1]) as i64);
    assert_eq!((batch.processed, batch.remaining, batch.total), (2, 1, 3));
    assert_eq!(image_codecs_in_rowid_order(&store), vec![1, 1, 0]);
}

#[test]
fn compression_worker_pool_is_bounded_by_cpu_count_and_hard_cap() {
    assert_eq!(compression::compression_worker_count(32), 8);
    assert_eq!(compression::compression_worker_count(8), 8);
    assert_eq!(compression::compression_worker_count(2), 2);
    assert_eq!(compression::compression_worker_count(1), 1);
    assert_eq!(compression::compression_worker_count(0), 1);
}

#[test]
fn compression_concurrency_adapts_to_payload_memory_pressure() {
    assert_eq!(compression::adaptive_worker_count(8, 1024), 8);
    assert_eq!(compression::adaptive_worker_count(8, 8 * 1024 * 1024), 8);
    assert_eq!(
        compression::adaptive_worker_count(8, 8 * 1024 * 1024 + 1),
        4
    );
    assert_eq!(
        compression::adaptive_worker_count(8, 32 * 1024 * 1024 + 1),
        2
    );
    assert_eq!(compression::adaptive_worker_count(3, usize::MAX), 2);
    assert_eq!(compression::adaptive_worker_count(1, 1024), 1);
}

#[test]
fn zstd_native_workers_fill_idle_capacity_without_oversubscription() {
    use compression::CompressionAlgorithm;

    assert_eq!(
        compression::internal_zstd_workers(8, 4, 4 * 1024 * 1024, CompressionAlgorithm::ZstdMax),
        1
    );
    assert_eq!(
        compression::internal_zstd_workers(8, 2, 4 * 1024 * 1024, CompressionAlgorithm::ZstdMax),
        3
    );
    assert_eq!(
        compression::internal_zstd_workers(8, 8, 4 * 1024 * 1024, CompressionAlgorithm::ZstdMax),
        0
    );
    assert_eq!(
        compression::internal_zstd_workers(8, 4, 16 * 1024 * 1024, CompressionAlgorithm::ZstdMax),
        1
    );
    assert_eq!(
        compression::internal_zstd_workers(8, 2, 64 * 1024 * 1024, CompressionAlgorithm::ZstdMax),
        0
    );
    assert_eq!(
        compression::internal_zstd_workers(8, 2, 1024, CompressionAlgorithm::Zstd),
        0
    );
}

#[test]
fn configured_compression_applies_to_new_images_and_can_return_to_none() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    assert!(
        store
            .compress_vault_batch("zstd", Some(100), 10, TEST_QUEUE_BUDGET)
            .expect("configure empty vault")
            .finalized
    );

    let image = vec![7; 2048];
    let thumbnail = vec![3; 512];
    store
        .insert_image(ImageInput {
            id: Some("new-zstd"),
            metadata_comment_json: &sample_metadata(),
            image_type: "image/png",
            image_bytes: &image,
            thumbnail_bytes: &thumbnail,
            created_at: Some(1),
        })
        .expect("insert compressed image");
    let codecs: (i64, i64) = store
        .conn
        .query_row(
            "SELECT image_codec, thumbnail_codec FROM images WHERE id = 'new-zstd'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read codecs");
    assert_eq!(codecs, (1, 1));

    let batch = store
        .compress_vault_batch("none", None, 10, TEST_QUEUE_BUDGET)
        .expect("decompress vault");
    assert!(batch.finalized);
    let (_, loaded, _) = store
        .load_full_image_bytes("new-zstd")
        .expect("load raw image");
    assert_eq!(loaded, image);
    assert_eq!(
        store.compression_config().expect("raw config").algorithm,
        "none"
    );
}

#[test]
fn zstd_max_uses_distinct_codec_and_rewrites_existing_zstd_rows_exactly() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    store
        .compress_vault_batch("zstd", Some(200), 10, TEST_QUEUE_BUDGET)
        .expect("configure zstd");

    let image = (0..32 * 1024)
        .map(|index| ((index / 31) % 13) as u8)
        .collect::<Vec<_>>();
    let thumbnail = vec![0xa5; 2048];
    store
        .insert_image(ImageInput {
            id: Some("zstd-to-max"),
            metadata_comment_json: &sample_metadata(),
            image_type: "image/png",
            image_bytes: &image,
            thumbnail_bytes: &thumbnail,
            created_at: Some(1),
        })
        .expect("insert zstd image");

    let batch = store
        .compress_vault_batch("zstd-max", Some(999), 10, TEST_QUEUE_BUDGET)
        .expect("rewrite with maximum compression");
    assert_eq!((batch.processed, batch.remaining, batch.total), (1, 0, 1));
    assert!(batch.finalized);
    assert_eq!(
        store.compression_config().expect("max config").algorithm,
        "zstd-max"
    );
    assert_eq!(
        store
            .compression_config()
            .expect("original size")
            .original_vault_size,
        Some(200),
        "the first compression baseline remains stable"
    );

    let codecs: (i64, i64) = store
        .conn
        .query_row(
            "SELECT image_codec, thumbnail_codec FROM images WHERE id = 'zstd-to-max'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read max codecs");
    assert_eq!(codecs, (2, 2));
    let (_, loaded_image, _) = store
        .load_full_image_bytes("zstd-to-max")
        .expect("load max image");
    assert_eq!(loaded_image, image);
    assert_eq!(gallery_thumbnails(&store, None)[0].1, thumbnail);

    store
        .insert_image(ImageInput {
            id: Some("new-max"),
            metadata_comment_json: &sample_metadata(),
            image_type: "image/png",
            image_bytes: &image,
            thumbnail_bytes: &thumbnail,
            created_at: Some(2),
        })
        .expect("insert max image");
    let new_codecs: (i64, i64) = store
        .conn
        .query_row(
            "SELECT image_codec, thumbnail_codec FROM images WHERE id = 'new-max'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read new max codecs");
    assert_eq!(new_codecs, (2, 2));
}

#[test]
fn creates_open_vault_and_indexes_v2_captions_without_legacy_backcompat() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    assert_eq!(store.backcompat_target().expect("backcompat target"), None);

    let image_id = store
        .insert_image(ImageInput {
            id: Some("img-1"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: None,
        })
        .expect("insert image");
    assert_eq!(image_id, "img-1");

    let captions_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM v2_captions", [], |row| row.get(0))
        .expect("count captions");
    assert_eq!(captions_count, 7);

    let links_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM v2_image_captions", [], |row| {
            row.get(0)
        })
        .expect("count links");
    assert_eq!(links_count, 7);

    let legacy_captions_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM captions", [], |row| row.get(0))
        .expect("count legacy captions");
    assert_eq!(legacy_captions_count, 0);
}

#[test]
fn stores_v2_metadata_compactly_and_loads_only_on_request() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    let metadata = sample_v2_metadata();

    store
        .insert_image(ImageInput {
            id: Some("v2-img"),
            metadata_comment_json: &metadata,
            image_type: "image/png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: Some(100),
        })
        .expect("insert v2 image");

    assert_eq!(
        store.schema_version().expect("schema version"),
        CURRENT_SCHEMA_VERSION
    );
    let metadata_len: i64 = store
        .conn
        .query_row(
            "SELECT length(metadata_json) FROM v2_image_metadata WHERE image_id = 'v2-img'",
            [],
            |row| row.get(0),
        )
        .expect("metadata length");
    assert!(
        metadata_len < metadata.len() as i64,
        "compressed encrypted metadata should stay smaller than raw JSON"
    );

    let loaded = store
        .load_image_metadata_json("v2-img")
        .expect("load metadata")
        .expect("metadata row");
    assert_eq!(loaded, metadata);

    let captions = store.load_captions().expect("captions");
    assert!(
        captions
            .iter()
            .any(|caption| caption.caption_type == "undesired")
    );
    assert!(
        captions
            .iter()
            .any(|caption| caption.caption_type == "chara_undesired")
    );
}

#[test]
fn tag_summaries_load_all_linked_image_ids_from_associations() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    let metadata = metadata_with_prompt("shared tag");

    for image_id in ["image-a", "image-b"] {
        store
            .insert_image(ImageInput {
                id: Some(image_id),
                metadata_comment_json: &metadata,
                image_type: "image/png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(100),
            })
            .expect("insert image");
    }

    let summary = store
        .load_tag_summaries()
        .expect("load tag summaries")
        .into_iter()
        .find(|tag| tag.text == "shared tag")
        .expect("shared tag summary");
    assert_eq!(summary.image_count, 2);
    assert_eq!(summary.image_ids, vec!["image-a", "image-b"]);
}

#[test]
fn migrates_v1_vaults_with_lossy_backfilled_metadata() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    crate::legacy::schema::write_backcompat_target(&store.conn, Some(1))
        .expect("enable v1-compatible legacy writes");
    store
        .insert_image(ImageInput {
            id: Some("legacy-img"),
            metadata_comment_json: &sample_metadata(),
            image_type: "image/png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: Some(100),
        })
        .expect("insert image");
    store
        .conn
        .execute("DELETE FROM v2_image_metadata", [])
        .expect("clear metadata");
    store
        .conn
        .execute("DELETE FROM v2_image_captions", [])
        .expect("clear v2 caption links");
    store
        .conn
        .execute("DELETE FROM v2_captions", [])
        .expect("clear v2 captions");
    store
        .conn
        .execute(
            "DELETE FROM vault_metadata WHERE key = 'schema_version'",
            [],
        )
        .expect("clear schema version");
    store
        .conn
        .execute(
            "DELETE FROM vault_metadata WHERE key = 'backcompat_target'",
            [],
        )
        .expect("clear backcompat target");

    assert_eq!(store.schema_version().expect("schema version"), 1);
    assert_eq!(store.load_captions().expect("legacy captions").len(), 7);
    assert!(store.needs_schema_migration().expect("needs migration"));
    assert_eq!(
        store.migrate_to_v2(Some(1)).expect("migrate"),
        CURRENT_SCHEMA_VERSION
    );
    assert_eq!(
        store.backcompat_target().expect("backcompat target"),
        Some(1)
    );
    assert!(!store.needs_schema_migration().expect("needs migration"));
    assert_eq!(store.load_captions().expect("v2 captions").len(), 7);

    let loaded = store
        .load_image_metadata_json("legacy-img")
        .expect("load metadata")
        .expect("metadata row");
    let parsed: serde_json::Value = serde_json::from_str(&loaded).expect("json");
    assert_eq!(parsed["prompt"], "A Cat,  Blue Sky,   soft light");
    assert_eq!(parsed["naivault_backfill"]["source_schema_version"], 1);
    assert_eq!(parsed["naivault_backfill"]["lossy"], true);
}

#[test]
fn no_backcompat_migration_discards_legacy_v1_metadata() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    crate::legacy::schema::write_backcompat_target(&store.conn, Some(1))
        .expect("enable v1-compatible legacy writes");
    store
        .insert_image(ImageInput {
            id: Some("legacy-img"),
            metadata_comment_json: &sample_metadata(),
            image_type: "image/png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: Some(100),
        })
        .expect("insert image");
    store
        .conn
        .execute("DELETE FROM v2_image_metadata", [])
        .expect("clear metadata");
    store
        .conn
        .execute("DELETE FROM v2_image_captions", [])
        .expect("clear v2 caption links");
    store
        .conn
        .execute("DELETE FROM v2_captions", [])
        .expect("clear v2 captions");
    store
        .conn
        .execute(
            "DELETE FROM vault_metadata WHERE key = 'schema_version'",
            [],
        )
        .expect("clear schema version");

    assert_eq!(
        store.migrate_to_v2(None).expect("migrate"),
        CURRENT_SCHEMA_VERSION
    );
    assert_eq!(store.backcompat_target().expect("backcompat target"), None);
    assert_eq!(store.load_captions().expect("v2 captions").len(), 7);
    assert!(
        store
            .load_image_metadata_json("legacy-img")
            .expect("metadata")
            .is_some()
    );

    let legacy_base: String = store
        .conn
        .query_row(
            "SELECT base_caption FROM images WHERE id = 'legacy-img'",
            [],
            |row| {
                let encrypted: Vec<u8> = row.get(0)?;
                Ok(store
                    .decrypt_string(&encrypted)
                    .expect("decrypt base caption"))
            },
        )
        .expect("legacy base caption");
    let legacy_charas: String = store
        .conn
        .query_row(
            "SELECT charas_caption FROM images WHERE id = 'legacy-img'",
            [],
            |row| {
                let encrypted: Vec<u8> = row.get(0)?;
                Ok(store
                    .decrypt_string(&encrypted)
                    .expect("decrypt charas caption"))
            },
        )
        .expect("legacy charas caption");
    let legacy_caption_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM captions", [], |row| row.get(0))
        .expect("legacy captions count");
    let legacy_link_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM image_captions", [], |row| row.get(0))
        .expect("legacy links count");

    assert_eq!(legacy_base, "");
    assert_eq!(legacy_charas, "[]");
    assert_eq!(legacy_caption_count, 0);
    assert_eq!(legacy_link_count, 0);
}

#[test]
fn v1_vaults_can_insert_images_without_upgrading() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    store
        .conn
        .execute(
            "DELETE FROM vault_metadata WHERE key = 'schema_version'",
            [],
        )
        .expect("clear schema version");
    store
        .conn
        .execute(
            "DELETE FROM vault_metadata WHERE key = 'backcompat_target'",
            [],
        )
        .expect("clear backcompat target");

    assert_eq!(store.schema_version().expect("schema version"), 1);
    store
        .insert_image(ImageInput {
            id: Some("v1-new-img"),
            metadata_comment_json: &sample_v2_metadata(),
            image_type: "image/png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: Some(200),
        })
        .expect("insert image into v1 vault");
    assert_eq!(store.schema_version().expect("schema version"), 1);

    let current_reader_captions = store.load_captions().expect("current reader captions");
    assert!(
        current_reader_captions
            .iter()
            .any(|caption| caption.text == "2boys")
    );

    let legacy_base: String = store
        .conn
        .query_row(
            "SELECT base_caption FROM images WHERE id = 'v1-new-img'",
            [],
            |row| {
                let encrypted: Vec<u8> = row.get(0)?;
                Ok(store
                    .decrypt_string(&encrypted)
                    .expect("decrypt base caption"))
            },
        )
        .expect("legacy base caption");
    assert_eq!(legacy_base, "2boys, park, ice cream cart");

    let legacy_captions_count: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*)
                 FROM image_captions ic
                 INNER JOIN captions c ON c.id = ic.caption_id
                 WHERE ic.image_id = 'v1-new-img'",
            [],
            |row| row.get(0),
        )
        .expect("legacy caption count");
    assert!(legacy_captions_count > 0);
}

#[test]
fn wraps_and_unlocks_master_password_vault_key() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(
        conn,
        LockMode::MasterPassword,
        Some("correct horse battery staple"),
    )
    .expect("password vault create");

    let image_id = store
        .insert_image(ImageInput {
            id: None,
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"secure-image",
            thumbnail_bytes: b"secure-thumb",
            created_at: None,
        })
        .expect("insert image");

    let mut store = store;
    let conn = std::mem::replace(&mut store.conn, Connection::open_in_memory().unwrap());
    let reopened = VaultStore::unlock(conn, Some("correct horse battery staple")).expect("unlock");
    let image_count: i64 = reopened
        .conn
        .query_row(
            "SELECT COUNT(*) FROM images WHERE id = ?1",
            params![image_id],
            |row| row.get(0),
        )
        .expect("count image");
    assert_eq!(image_count, 1);
}

#[test]
fn deleting_category_only_removes_links_not_images() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

    let image_id = store
        .insert_image(ImageInput {
            id: Some("img-keep"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: None,
        })
        .expect("insert image");
    let category_id = store.add_category("to-delete").expect("add category");
    store
        .assign_image_to_category(&image_id, &category_id)
        .expect("assign image to category");

    let deleted = store
        .delete_category(&category_id)
        .expect("delete category should succeed");
    assert!(deleted);

    let image_count: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM images WHERE id = ?1",
            params![image_id],
            |row| row.get(0),
        )
        .expect("count image");
    assert_eq!(image_count, 1);

    let category_count: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM categories WHERE id = ?1",
            params![category_id],
            |row| row.get(0),
        )
        .expect("count category");
    assert_eq!(category_count, 0);

    let link_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM category_images", [], |row| row.get(0))
        .expect("count links");
    assert_eq!(link_count, 0);
}

#[test]
fn deleting_image_cleans_links_from_legacy_tables_without_foreign_keys() {
    let store =
        VaultStore::create(Connection::open_in_memory().unwrap(), LockMode::Open, None).unwrap();
    store
        .insert_image(ImageInput {
            id: Some("legacy-delete"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: None,
        })
        .unwrap();
    store.conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DROP TABLE category_images;
         DROP TABLE image_captions;
         DROP TABLE v2_image_captions;
         CREATE TABLE category_images (image_id TEXT NOT NULL, category_id TEXT NOT NULL);
         CREATE TABLE image_captions (image_id TEXT NOT NULL, caption_id TEXT NOT NULL, chara_idx INTEGER NULL);
         CREATE TABLE v2_image_captions (image_id TEXT NOT NULL, caption_id TEXT NOT NULL, chara_idx INTEGER NULL);
         INSERT INTO category_images VALUES ('legacy-delete', 'missing-category');
         INSERT INTO image_captions VALUES ('legacy-delete', 'missing-caption', NULL);
         INSERT INTO v2_image_captions VALUES ('legacy-delete', 'missing-caption', NULL);",
    ).unwrap();

    assert!(store.delete_image("legacy-delete").unwrap());
    for table in ["category_images", "image_captions", "v2_image_captions"] {
        let links: i64 = store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(links, 0, "{table}");
    }
}

#[test]
fn loads_thumbnails_filtered_by_category_id() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

    let image_a = store
        .insert_image(ImageInput {
            id: Some("img-a"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image-a",
            thumbnail_bytes: b"thumb-a",
            created_at: None,
        })
        .expect("insert image a");
    let image_b = store
        .insert_image(ImageInput {
            id: Some("img-b"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image-b",
            thumbnail_bytes: b"thumb-b",
            created_at: None,
        })
        .expect("insert image b");

    let cat_a = store.add_category("cat-a").expect("add category a");
    let cat_b = store.add_category("cat-b").expect("add category b");
    store
        .assign_image_to_category(&image_a, &cat_a)
        .expect("assign image a");
    store
        .assign_image_to_category(&image_b, &cat_b)
        .expect("assign image b");

    let page = gallery_thumbnails(&store, Some(&cat_a));
    assert_eq!(page.len(), 1);
    assert_eq!(page[0], (image_a, b"thumb-a".to_vec()));
}

#[test]
fn load_captions_excludes_orphan_rows() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

    store
        .insert_image(ImageInput {
            id: Some("img-1"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: None,
        })
        .expect("insert image");

    store
        .conn
        .execute("DELETE FROM v2_image_captions", [])
        .expect("delete all caption links");

    let captions = store.load_captions().expect("load captions");
    assert!(captions.is_empty());
}

#[test]
fn caption_upsert_reuses_existing_tags() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

    store
        .insert_image(ImageInput {
            id: Some("img-1"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: None,
        })
        .expect("insert image 1");
    store
        .insert_image(ImageInput {
            id: Some("img-2"),
            metadata_comment_json: &sample_metadata(),
            image_type: "png",
            image_bytes: b"image2",
            thumbnail_bytes: b"thumb2",
            created_at: None,
        })
        .expect("insert image 2");

    let captions_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM v2_captions", [], |row| row.get(0))
        .expect("count captions");
    let links_count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM v2_image_captions", [], |row| {
            row.get(0)
        })
        .expect("count links");

    assert_eq!(captions_count, 7);
    assert_eq!(links_count, 14);
}

#[test]
fn tag_rebuild_repairs_cross_type_caption_identity_from_metadata() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    let metadata = cross_type_metadata();
    store
        .insert_image(ImageInput {
            id: Some("img-1"),
            metadata_comment_json: &metadata,
            image_type: "png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: Some(1),
        })
        .expect("insert image");

    // Simulate a vault produced before hash domain separation: only the last
    // caption type for this token survived in the active index.
    store
        .conn
        .execute("DELETE FROM v2_image_captions", [])
        .expect("clear links");
    store
        .conn
        .execute("DELETE FROM v2_captions", [])
        .expect("clear captions");
    let legacy_hash = store.legacy_caption_lookup_hash("same tag");
    let encrypted = store.encrypt_string("same tag").expect("encrypt tag");
    store
        .conn
        .execute(
            "INSERT INTO v2_captions (id, text, type, parent_id, lookup_hash, created_at)
             VALUES ('legacy-caption', ?1, 'generic', NULL, ?2, 1)",
            params![encrypted, legacy_hash],
        )
        .expect("insert legacy caption");
    store
        .conn
        .execute(
            "INSERT INTO v2_image_captions (image_id, caption_id, chara_idx)
             VALUES ('img-1', 'legacy-caption', NULL)",
            [],
        )
        .expect("insert legacy link");

    let batch = store.rebuild_tags_batch(10).expect("rebuild tags");
    assert!(batch.finalized);

    for caption_type in ["generic", "undesired", "chara", "chara_undesired"] {
        assert_eq!(
            store
                .find_image_ids_by_caption(caption_type, "same tag")
                .expect("find rebuilt caption"),
            vec!["img-1"]
        );
    }
    let types = store
        .load_captions()
        .expect("load rebuilt captions")
        .into_iter()
        .filter(|caption| caption.text == "same tag")
        .map(|caption| caption.caption_type)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(types.len(), 4);
}

#[test]
fn tag_rebuild_is_batched_cancellable_and_preserves_backcompat_tables() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    crate::legacy::schema::write_backcompat_target(&store.conn, Some(1))
        .expect("enable backcompat");

    for image_id in ["img-1", "img-2"] {
        store
            .insert_image(ImageInput {
                id: Some(image_id),
                metadata_comment_json: &metadata_with_prompt("shared tag"),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(1),
            })
            .expect("insert image");
    }

    let live_tags_before = store
        .load_tag_summaries()
        .expect("load live tags before rebuild")
        .into_iter()
        .map(|tag| (tag.text, tag.caption_type, tag.image_count, tag.image_ids))
        .collect::<Vec<_>>();

    let first_batch = store.rebuild_tags_batch(1).expect("first rebuild batch");
    assert!(!first_batch.finalized);
    let live_tags_during = store
        .load_tag_summaries()
        .expect("load live tags during rebuild")
        .into_iter()
        .map(|tag| (tag.text, tag.caption_type, tag.image_count, tag.image_ids))
        .collect::<Vec<_>>();
    assert_eq!(live_tags_during, live_tags_before);
    assert!(
        store
            .insert_image(ImageInput {
                id: Some("blocked"),
                metadata_comment_json: &metadata_with_prompt("blocked"),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(1),
            })
            .is_err()
    );
    assert!(store.cancel_tag_rebuild().expect("cancel rebuild"));
    let live_tags_after_cancel = store
        .load_tag_summaries()
        .expect("load live tags after cancellation")
        .into_iter()
        .map(|tag| (tag.text, tag.caption_type, tag.image_count, tag.image_ids))
        .collect::<Vec<_>>();
    assert_eq!(live_tags_after_cancel, live_tags_before);

    loop {
        let batch = store.rebuild_tags_batch(1).expect("resume rebuild");
        if batch.finalized {
            break;
        }
    }
    let v1_links: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM image_captions", [], |row| row.get(0))
        .expect("count rebuilt v1 links");
    let v2_links: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM v2_image_captions", [], |row| {
            row.get(0)
        })
        .expect("count rebuilt v2 links");
    assert_eq!(v1_links, 2);
    assert_eq!(v2_links, 2);
}

#[test]
fn tag_rebuild_finalizes_an_empty_vault() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

    let batch = store.rebuild_tags_batch(50).expect("rebuild empty vault");
    assert!(batch.finalized);
    assert_eq!(batch.total, 0);
    assert_eq!(batch.processed, 0);
    assert_eq!(batch.remaining, 0);
    assert!(
        store
            .load_tag_summaries()
            .expect("load empty tags")
            .is_empty()
    );
}

#[test]
fn filtered_summary_page_applies_sql_eligible_filters_and_paging() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    let category_a = store.add_category("a").expect("add category a");
    let category_b = store.add_category("b").expect("add category b");

    for (image_id, caption, created_at) in [
        ("img-old", "alpha", 10),
        ("img-middle", "beta", 20),
        ("img-new", "gamma", 30),
    ] {
        store
            .insert_image(ImageInput {
                id: Some(image_id),
                metadata_comment_json: &metadata_with_prompt(caption),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(created_at),
            })
            .expect("insert image");
    }
    store
        .assign_image_to_category("img-old", &category_a)
        .expect("assign old");
    store
        .assign_image_to_category("img-middle", &category_a)
        .expect("assign middle a");
    store
        .assign_image_to_category("img-middle", &category_b)
        .expect("assign middle b");

    let recent = store
        .load_filtered_thumbnail_summary(
            &ThumbnailSummaryFilter {
                min_created_at: Some(20),
                sort: ThumbnailSummarySort::Newest,
                category_mode: ThumbnailSummaryCategoryMode::Any,
                category_ids: Vec::new(),
                caption_type: None,
                caption_text: None,
                search: None,
            },
            1,
            0,
            None,
        )
        .expect("load recent page");
    assert_eq!(recent.total, 2);
    assert_eq!(recent.items[0].id, "img-new");
    assert_eq!(recent.next_offset, Some(1));

    let selected_all = store
        .load_filtered_thumbnail_summary(
            &ThumbnailSummaryFilter {
                min_created_at: None,
                sort: ThumbnailSummarySort::Oldest,
                category_mode: ThumbnailSummaryCategoryMode::SelectedAll,
                category_ids: vec![category_a.clone(), category_b.clone()],
                caption_type: None,
                caption_text: None,
                search: None,
            },
            10,
            0,
            None,
        )
        .expect("load selected-all page");
    assert_eq!(selected_all.total, 1);
    assert_eq!(selected_all.items[0].id, "img-middle");

    let exact_caption = store
        .load_filtered_thumbnail_summary(
            &ThumbnailSummaryFilter {
                min_created_at: None,
                sort: ThumbnailSummarySort::Newest,
                category_mode: ThumbnailSummaryCategoryMode::Any,
                category_ids: Vec::new(),
                caption_type: Some("generic".to_string()),
                caption_text: Some("alpha".to_string()),
                search: None,
            },
            10,
            0,
            Some(&category_a),
        )
        .expect("load exact caption page");
    assert_eq!(exact_caption.total, 1);
    assert_eq!(exact_caption.items[0].id, "img-old");
}

#[test]
fn schema_indexes_caption_links_by_caption_id_for_filtered_lookup() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    crate::legacy::schema::initialize_schema(&conn).expect("initialize schema");
    for (table, expected_index) in [
        ("image_captions", "idx_image_captions_caption_id_image_id"),
        (
            "v2_image_captions",
            "idx_v2_image_captions_caption_id_image_id",
        ),
    ] {
        let mut stmt = conn
            .prepare(&format!("PRAGMA index_list({table})"))
            .expect("prepare index list");
        let indexes = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .expect("query index list")
            .collect::<Result<Vec<_>, _>>()
            .expect("read index names");
        assert!(indexes.iter().any(|index| index == expected_index));
    }
}

#[test]
fn compression_keeps_completed_chunks_after_failure_and_resumes_after_reopen() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("resume.db");
    let store = VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap();
    // The worker pool is capped at eight, so the bad ninth row is in a later chunk.
    insert_queue_test_images(&store, &[1024; 9]);
    let original: Vec<u8> = store
        .conn
        .query_row(
            "SELECT image FROM images WHERE id = 'queued-8'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    store
        .conn
        .execute("UPDATE images SET image = X'00' WHERE id = 'queued-8'", [])
        .unwrap();
    assert!(
        store
            .compress_vault_batch("zstd", Some(10000), 9, TEST_QUEUE_BUDGET)
            .is_err()
    );
    let completed = image_codecs_in_rowid_order(&store)
        .iter()
        .filter(|&&codec| codec == 1)
        .count();
    assert!(completed > 0 && completed < 9);
    let checkpoint: Vec<u8> = store
        .conn
        .query_row(
            "SELECT image FROM images WHERE id = 'queued-0'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(store);
    let store = VaultStore::unlock(Connection::open(&path).unwrap(), None).unwrap();
    assert_eq!(store.compression_config().unwrap().algorithm, "zstd");
    store
        .conn
        .execute(
            "UPDATE images SET image = ?1 WHERE id = 'queued-8'",
            params![original],
        )
        .unwrap();
    let resumed = store
        .compress_vault_batch("zstd", None, 9, TEST_QUEUE_BUDGET)
        .unwrap();
    assert_eq!(resumed.queued_items, (9 - completed) as u32);
    assert!(resumed.finalized);
    let after: Vec<u8> = store
        .conn
        .query_row(
            "SELECT image FROM images WHERE id = 'queued-0'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after, checkpoint);
    assert_eq!(
        store.load_full_image_bytes("queued-8").unwrap().1,
        vec![9; 1024]
    );
}

#[test]
fn compression_preserves_already_converted_payload_in_mixed_codec_row() {
    let store =
        VaultStore::create(Connection::open_in_memory().unwrap(), LockMode::Open, None).unwrap();
    insert_queue_test_images(&store, &[1024]);
    store
        .compress_vault_batch("zstd", None, 1, TEST_QUEUE_BUDGET)
        .unwrap();
    let original: Vec<u8> = store
        .conn
        .query_row(
            "SELECT image FROM images WHERE id = 'queued-0'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let raw_thumbnail = store.encrypt_bytes(&[0x80; 128]).unwrap();
    store.conn.execute(
        "UPDATE images SET thumbnail = ?1, thumbnail_codec = 0, image_original_size = NULL WHERE id = 'queued-0'",
        params![raw_thumbnail],
    ).unwrap();
    store
        .compress_vault_batch("zstd", None, 1, TEST_QUEUE_BUDGET)
        .unwrap();
    let (after, size): (Vec<u8>, i64) = store
        .conn
        .query_row(
            "SELECT image, image_original_size FROM images WHERE id = 'queued-0'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, original);
    assert_eq!(size, 1024);
    assert_eq!(
        store.load_full_image_bytes("queued-0").unwrap().1,
        vec![1; 1024]
    );
}

#[test]
fn summary_page_by_ids_returns_only_those_images_in_request_order() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
    for (image_id, created_at) in [("img-a", 10), ("img-b", 20), ("img-c", 30)] {
        store
            .insert_image(ImageInput {
                id: Some(image_id),
                metadata_comment_json: &metadata_with_prompt(image_id),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(created_at),
            })
            .expect("insert image");
    }

    let ids = [
        "img-c".to_string(),
        "missing".to_string(),
        "img-a".to_string(),
    ];
    let page = store
        .load_thumbnail_summary_by_ids(&ids, 10, 0)
        .expect("load by ids");
    let found: Vec<&str> = page.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(found, ["img-c", "img-a"]);

    let absent = store
        .load_thumbnail_summary_by_ids(&["nai_unknown".to_string()], 1, 0)
        .expect("load absent id");
    assert!(
        absent.items.is_empty(),
        "an unknown id must not return other images"
    );
}

#[test]
fn vault_cipher_is_wire_compatible_with_crypto_module() {
    let key = crate::legacy::crypto::new_vault_key();
    let cipher = crypto_helpers::VaultCipher::new(&key).expect("cipher");
    for plain in [&b""[..], b"long hair", &[7_u8; 20_000][..]] {
        let legacy = crate::legacy::crypto::encrypt_with_key(&key, plain).expect("legacy encrypt");
        assert_eq!(cipher.decrypt(&legacy).expect("decrypt legacy"), plain);
        let sealed = cipher.encrypt(plain).expect("encrypt");
        assert_eq!(
            crate::legacy::crypto::decrypt_with_key(&key, &sealed).expect("legacy decrypt"),
            plain
        );
        let mut tampered = sealed.clone();
        *tampered.last_mut().expect("tag byte") ^= 1;
        assert!(cipher.decrypt(&tampered).is_err());
    }
    assert!(cipher.decrypt(&[0_u8; 5]).is_err());
}

type CaptionRow = (String, String, String, i64);

/// The per-image caption read the link index replaced, kept as an oracle.
fn sql_image_captions(store: &VaultStore, image_id: &str) -> Vec<CaptionRow> {
    let mut stmt = store
        .conn
        .prepare(
            "SELECT DISTINCT c.id, c.text, c.type, c.created_at, c.rowid
             FROM v2_image_captions ic
             INNER JOIN v2_captions c ON c.id = ic.caption_id
             WHERE ic.image_id = ?1
             ORDER BY c.type ASC, c.created_at DESC, c.rowid DESC",
        )
        .expect("prepare oracle");
    stmt.query_map(params![image_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Vec<u8>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })
    .expect("query oracle")
    .map(|row| {
        let (id, text, caption_type, created_at) = row.expect("oracle row");
        (
            id,
            store.decrypt_string(&text).expect("decrypt"),
            caption_type,
            created_at,
        )
    })
    .collect()
}

fn sql_image_categories(store: &VaultStore, image_id: &str) -> Vec<String> {
    let mut stmt = store
        .conn
        .prepare(
            "SELECT cat.id FROM category_images ci
             INNER JOIN categories cat ON cat.id = ci.category_id
             WHERE ci.image_id = ?1
             ORDER BY cat.created_at DESC, cat.rowid DESC",
        )
        .expect("prepare oracle");
    stmt.query_map(params![image_id], |row| row.get(0))
        .expect("query oracle")
        .collect::<Result<_, _>>()
        .expect("oracle rows")
}

fn sql_tag_summaries(store: &VaultStore) -> Vec<(String, String, Vec<String>)> {
    let mut stmt = store
        .conn
        .prepare(
            "SELECT c.id, c.text, c.type FROM v2_captions c
             WHERE EXISTS (SELECT 1 FROM v2_image_captions ic WHERE ic.caption_id = c.id)
             ORDER BY c.type ASC, c.created_at DESC, c.rowid DESC",
        )
        .expect("prepare oracle");
    let tags = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .expect("query oracle")
        .collect::<Result<Vec<_>, _>>()
        .expect("oracle rows");
    tags.into_iter()
        .map(|(id, text, caption_type)| {
            let mut ids = store
                .conn
                .prepare(
                    "SELECT DISTINCT image_id FROM v2_image_captions
                     WHERE caption_id = ?1 ORDER BY image_id",
                )
                .expect("prepare ids")
                .query_map(params![id], |row| row.get::<_, String>(0))
                .expect("query ids")
                .collect::<Result<Vec<_>, _>>()
                .expect("id rows");
            ids.dedup();
            (
                store.decrypt_string(&text).expect("decrypt"),
                caption_type,
                ids,
            )
        })
        .collect()
}

fn assert_reads_match_sql(store: &VaultStore) {
    let summaries = store
        .load_filtered_thumbnail_summary(
            &ThumbnailSummaryFilter {
                min_created_at: None,
                sort: ThumbnailSummarySort::Newest,
                category_mode: ThumbnailSummaryCategoryMode::Any,
                category_ids: Vec::new(),
                caption_type: None,
                caption_text: None,
                search: None,
            },
            1000,
            0,
            None,
        )
        .expect("summaries");
    for summary in &summaries.items {
        let expected = sql_image_captions(store, &summary.id);
        let actual = store
            .load_image_captions(&summary.id)
            .expect("image captions")
            .iter()
            .map(|c| {
                (
                    c.id.clone(),
                    c.text.clone(),
                    c.caption_type.clone(),
                    c.created_at,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "captions of {}", summary.id);
        let categories = sql_image_categories(store, &summary.id);
        let actual = summary
            .categories
            .iter()
            .map(|c| c.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(actual, categories, "summary categories of {}", summary.id);
        let expected_primary = expected
            .iter()
            .find(|c| c.2 == "generic")
            .or(expected.first())
            .map(|c| c.1.clone());
        assert_eq!(summary.primary_caption, expected_primary);
    }

    let tags = store
        .load_tag_summaries()
        .expect("tags")
        .into_iter()
        .map(|t| {
            assert_eq!(t.image_count as usize, t.image_ids.len());
            (t.text, t.caption_type, t.image_ids)
        })
        .collect::<Vec<_>>();
    let expected_tags = sql_tag_summaries(store);
    assert_eq!(tags, expected_tags);
    let captions = store.load_captions().expect("captions");
    let expected_captions = expected_tags
        .iter()
        .flat_map(|(text, caption_type, ids)| {
            ids.iter()
                .map(move |id| (text.clone(), caption_type.clone(), id.clone()))
        })
        .collect::<Vec<_>>();
    let captions = captions
        .into_iter()
        .map(|c| (c.text, c.caption_type, c.image_id))
        .collect::<Vec<_>>();
    assert_eq!(captions, expected_captions);
}

fn tagged_metadata(seed: usize) -> String {
    let tags = (0..12)
        .map(|n| format!("Tag {}", (seed * 7 + n * n) % 23))
        .collect::<Vec<_>>()
        .join(", ");
    serde_json::json!({
        "prompt": tags,
        "uc": "lowres, bad hands",
        "v4_prompt": { "caption": {
            "base_caption": tags,
            "char_captions": [
                { "char_caption": format!("Tag {}, solo", seed % 5) },
                { "char_caption": format!("Tag {}, solo", seed % 3) }
            ]
        } },
        "v4_negative_prompt": { "caption": {
            "base_caption": "lowres, bad hands",
            "char_captions": [{ "char_caption": "extra arms" }]
        } }
    })
    .to_string()
}

#[test]
fn link_index_reads_match_sql_through_mutations() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("index.naivl");
    let store = VaultStore::create(Connection::open(&path).expect("open"), LockMode::Open, None)
        .expect("create");
    let categories = (0..4)
        .map(|n| store.add_category(&format!("Cat {n}")).expect("category"))
        .collect::<Vec<_>>();
    let insert = |seed: usize| {
        store
            .insert_image(ImageInput {
                id: None,
                metadata_comment_json: &tagged_metadata(seed),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(100 + (seed as i64 / 3)),
            })
            .expect("insert")
    };
    let ids = (0..30).map(insert).collect::<Vec<_>>();
    for (n, id) in ids.iter().enumerate().step_by(2) {
        store
            .assign_image_to_category(id, &categories[n % categories.len()])
            .expect("assign");
    }
    assert_reads_match_sql(&store);

    // Patched by this connection's own mutations.
    let added = (30..36).map(insert).collect::<Vec<_>>();
    store
        .assign_image_to_category(&added[0], &categories[1])
        .expect("assign");
    store
        .assign_image_to_category(&ids[1], &categories[3])
        .expect("assign");
    assert!(store.delete_image(&ids[4]).expect("delete image"));
    assert!(
        store
            .delete_category(&categories[2])
            .expect("delete category")
    );
    assert!(!store.delete_image("missing").expect("delete missing"));
    assert_reads_match_sql(&store);

    // A commit from another connection is noticed through data_version,
    // here under WAL (the mode a local vault runs in).
    assert_eq!(store.journal_mode, journal::JournalMode::Wal);
    let other = Connection::open(&path).expect("second connection");
    other
        .execute(
            "INSERT INTO category_images (image_id, category_id) VALUES (?1, ?2)",
            params![ids[3], categories[0]],
        )
        .expect("external assign");
    other
        .execute(
            "DELETE FROM v2_image_captions WHERE image_id = ?1",
            params![ids[5]],
        )
        .expect("external unlink");
    drop(other);
    assert_reads_match_sql(&store);

    // A failed mutation must not leave a stale index behind.
    store.add_category("Cat new").expect("category");
    let error = store.insert_image(ImageInput {
        id: Some(&ids[0]),
        metadata_comment_json: &tagged_metadata(99),
        image_type: "png",
        image_bytes: b"image",
        thumbnail_bytes: b"thumb",
        created_at: None,
    });
    assert!(error.is_err());
    assert_reads_match_sql(&store);

    // Tag rebuild rewrites the caption tables wholesale.
    while !store.rebuild_tags_batch(7).expect("rebuild").finalized {}
    assert_reads_match_sql(&store);
}

#[test]
fn deleting_image_removes_only_its_orphaned_captions() {
    let store =
        VaultStore::create(Connection::open_in_memory().unwrap(), LockMode::Open, None).unwrap();
    for (id, prompt) in [("keep", "shared, kept"), ("drop", "shared, unique")] {
        store
            .insert_image(ImageInput {
                id: Some(id),
                metadata_comment_json: &metadata_with_prompt(prompt),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: None,
            })
            .unwrap();
    }
    let caption_exists = |text: &str| -> bool {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM v2_captions WHERE lookup_hash = ?1",
                params![store.caption_lookup_hash(text, "generic")],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            > 0
    };
    assert!(caption_exists("unique"));

    assert!(store.delete_image("drop").unwrap());
    assert!(!caption_exists("unique"));
    assert!(caption_exists("shared"));
    assert!(caption_exists("kept"));
    let tags = store.load_tag_summaries().unwrap();
    let texts = tags.iter().map(|tag| tag.text.as_str()).collect::<Vec<_>>();
    assert_eq!(texts.len(), 2);
    assert!(texts.contains(&"shared") && texts.contains(&"kept"));
}

fn sidecar(path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn file_journal_mode(path: &std::path::Path) -> String {
    Connection::open(path)
        .unwrap()
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap()
}

fn insert_plain_image(store: &VaultStore, id: &str) {
    store
        .insert_image(ImageInput {
            id: Some(id),
            metadata_comment_json: &metadata_with_prompt("cat, sky"),
            image_type: "png",
            image_bytes: b"image",
            thumbnail_bytes: b"thumb",
            created_at: Some(10),
        })
        .unwrap();
}

struct ForceLocality;

impl ForceLocality {
    fn set(local: Option<bool>) -> Self {
        journal::FORCE_LOCAL_FILESYSTEM.with(|cell| cell.set(local));
        Self
    }
}

impl Drop for ForceLocality {
    fn drop(&mut self) {
        journal::FORCE_LOCAL_FILESYSTEM.with(|cell| cell.set(None));
    }
}

#[test]
fn local_vault_runs_in_wal_and_closes_to_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wal.naivl");
    let store = VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap();
    assert_eq!(store.journal_mode, journal::JournalMode::Wal);
    let mode: String = store
        .conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let synchronous: i64 = store
        .conn
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .unwrap();
    assert_eq!(synchronous, 1, "WAL runs with synchronous=NORMAL");
    let autocheckpoint: i64 = store
        .conn
        .query_row("PRAGMA wal_autocheckpoint", [], |row| row.get(0))
        .unwrap();
    assert_eq!(autocheckpoint, 8192);
    insert_plain_image(&store, "kept");
    assert!(sidecar(&path, "-wal").exists());
    drop(store);

    assert!(!sidecar(&path, "-wal").exists());
    assert!(!sidecar(&path, "-shm").exists());
    assert_eq!(file_journal_mode(&path), "delete");

    let store = VaultStore::unlock(Connection::open(&path).unwrap(), None).unwrap();
    assert_eq!(
        gallery_thumbnails(&store, None),
        [("kept".to_string(), b"thumb".to_vec())]
    );
}

#[test]
fn failed_unlock_still_leaves_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("failed.naivl");
    drop(VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap());
    assert!(VaultStore::unlock(Connection::open(&path).unwrap(), Some("pw")).is_err());
    assert!(!sidecar(&path, "-wal").exists());
    assert_eq!(file_journal_mode(&path), "delete");
}

#[test]
fn network_vault_leaves_wal_mode_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("moved.naivl");
    drop(VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap());
    // A vault left in WAL mode, e.g. by a crash or an older build, then
    // moved onto a network share.
    let raw = Connection::open(&path).unwrap();
    let mode: String = raw
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    drop(raw);
    assert_eq!(file_journal_mode(&path), "wal");

    let _remote = ForceLocality::set(Some(false));
    let store = VaultStore::unlock(Connection::open(&path).unwrap(), None).unwrap();
    assert_eq!(store.journal_mode, journal::JournalMode::Delete);
    insert_plain_image(&store, "remote");
    assert!(!sidecar(&path, "-wal").exists());
    let mode: String = store
        .conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    drop(store);
    assert_eq!(file_journal_mode(&path), "delete");
}

#[test]
fn crashed_wal_vault_recovers_committed_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crash.naivl");
    let store = VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap();
    insert_plain_image(&store, "committed");
    // What a crash leaves on disk: the main file plus its WAL, never
    // checkpointed. Copy both while the store is still open.
    let crashed = dir.path().join("copy.naivl");
    std::fs::copy(&path, &crashed).unwrap();
    std::fs::copy(sidecar(&path, "-wal"), sidecar(&crashed, "-wal")).unwrap();
    drop(store);

    // Without its WAL the main file does not hold the committed row yet, so
    // the copy really depends on WAL recovery.
    let bare = dir.path().join("bare.naivl");
    std::fs::copy(&crashed, &bare).unwrap();
    let bare_rows: i64 = Connection::open(&bare)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))
        .unwrap_or(0);
    assert_eq!(bare_rows, 0);

    let store = VaultStore::unlock(Connection::open(&crashed).unwrap(), None).unwrap();
    let page = gallery_thumbnails(&store, None);
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].0, "committed");
    drop(store);
    assert!(!sidecar(&crashed, "-wal").exists());
    assert!(!sidecar(&crashed, "-shm").exists());
    assert_eq!(file_journal_mode(&crashed), "delete");
}

#[test]
fn compaction_checkpoints_before_reporting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact.naivl");
    let store = VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap();
    for idx in 0..8 {
        store
            .insert_image(ImageInput {
                id: Some(&format!("img-{idx}")),
                metadata_comment_json: &metadata_with_prompt("cat, sky"),
                image_type: "png",
                image_bytes: &vec![idx as u8; 64 * 1024],
                thumbnail_bytes: &vec![idx as u8; 8 * 1024],
                created_at: Some(10 + idx),
            })
            .unwrap();
    }
    let batch = store
        .compress_vault_batch("zstd", None, 64, TEST_QUEUE_BUDGET)
        .unwrap();
    assert!(batch.finalized);
    // Still open: the compacted database is entirely in the main file.
    assert_eq!(
        std::fs::metadata(sidecar(&path, "-wal")).map_or(0, |m| m.len()),
        0
    );
    let main_bytes = std::fs::metadata(&path).unwrap().len();
    let (page_count, page_size): (u64, u64) = store
        .conn
        .query_row(
            "SELECT * FROM pragma_page_count, pragma_page_size",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(main_bytes, page_count * page_size);
    assert!(
        main_bytes < 8 * 64 * 1024,
        "zstd compacted the repetitive payloads"
    );
}

/// Rewrites a vault into the schema 2 layout: thumbnails back in
/// `images.thumbnail`, the indexes v3 dropped recreated, schema_version 2.
pub(super) fn downgrade_to_v2_layout(conn: &Connection) {
    conn.execute_batch(
        "UPDATE images SET
            thumbnail = (SELECT t.thumbnail FROM image_thumbnails t WHERE t.image_id = images.id),
            thumbnail_codec = (SELECT t.codec FROM image_thumbnails t WHERE t.image_id = images.id),
            thumbnail_original_size =
                (SELECT t.original_size FROM image_thumbnails t WHERE t.image_id = images.id);
         DELETE FROM image_thumbnails;
         CREATE INDEX idx_images_created_at ON images(created_at DESC);
         CREATE INDEX idx_captions_created_at ON captions(created_at DESC);
         CREATE INDEX idx_v2_captions_created_at ON v2_captions(created_at DESC);
         CREATE INDEX idx_v2_image_captions_image_id ON v2_image_captions(image_id);
         CREATE INDEX idx_categories_created_at ON categories(created_at DESC);
         UPDATE vault_metadata SET value = CAST('2' AS BLOB) WHERE key = 'schema_version';",
    )
    .expect("downgrade to the v2 layout");
}

fn index_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'index' AND name = ?1",
        params![name],
        |row| row.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

fn thumbnails_by_id(store: &VaultStore) -> Vec<(String, Vec<u8>)> {
    let mut items = gallery_thumbnails(store, None);
    items.sort();
    items
}

fn legacy_thumbnail_count(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM images WHERE length(thumbnail) > 0",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn v2_vault_migrates_thumbnails_out_of_images_in_resumable_batches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v2.naivl");
    let store = VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap();
    let category = store.add_category("Cats").unwrap();
    for idx in 0..7 {
        let id = format!("img-{idx}");
        store
            .insert_image(ImageInput {
                id: Some(&id),
                metadata_comment_json: &tagged_metadata(idx),
                image_type: "png",
                image_bytes: &vec![idx as u8; 4096],
                thumbnail_bytes: &vec![0x80 + idx as u8; 300 + idx],
                created_at: Some(100 + idx as i64),
            })
            .unwrap();
        if idx % 2 == 0 {
            store.assign_image_to_category(&id, &category).unwrap();
        }
    }
    let expected = thumbnails_by_id(&store);
    let expected_stats = store.compression_config().unwrap();
    downgrade_to_v2_layout(&store.conn);
    drop(store);

    let store = VaultStore::unlock(Connection::open(&path).unwrap(), None).unwrap();
    assert_eq!(store.schema_version().unwrap(), 2);
    assert!(store.needs_schema_migration().unwrap());
    // Reads fall back to images.thumbnail before the migration.
    assert_eq!(thumbnails_by_id(&store), expected);
    assert_eq!(gallery_thumbnails(&store, Some(&category)).len(), 4);
    let stats = store.compression_config().unwrap();
    assert_eq!(
        stats.original_payload_bytes,
        expected_stats.original_payload_bytes
    );
    assert_eq!(
        stats.stored_payload_bytes,
        expected_stats.stored_payload_bytes
    );

    let first = store.migrate_to_v2_batch(Some(1), 3).unwrap();
    assert_eq!(
        (
            first.processed,
            first.remaining,
            first.total,
            first.finalized
        ),
        (3, 4, 7, false)
    );
    assert_eq!(first.schema_version, 2);
    assert_eq!(legacy_thumbnail_count(&store.conn), 4);

    // Half-migrated: every read path still sees every thumbnail, and writes
    // in between land in the new table.
    assert_eq!(thumbnails_by_id(&store), expected);
    let ids = expected
        .iter()
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    let by_ids = store.load_thumbnail_summary_by_ids(&ids, 10, 0).unwrap();
    assert_eq!(by_ids.items.len(), 7);
    for item in &by_ids.items {
        assert!(
            store.load_thumbnail(&item.id).unwrap().is_some(),
            "{}",
            item.id
        );
    }
    assert!(store.update_thumbnail("img-6", b"replaced").unwrap());
    assert!(store.delete_image("img-5").unwrap());
    store
        .insert_image(ImageInput {
            id: Some("late"),
            metadata_comment_json: &tagged_metadata(42),
            image_type: "png",
            image_bytes: b"late image",
            thumbnail_bytes: b"late thumb",
            created_at: Some(1),
        })
        .unwrap();
    // img-6 and img-5 were still pending; the update moved img-6.
    assert_eq!(legacy_thumbnail_count(&store.conn), 2);
    drop(store);

    // Resumes after a reopen.
    let store = VaultStore::unlock(Connection::open(&path).unwrap(), None).unwrap();
    let last = store.migrate_to_v2_batch(Some(1), 3).unwrap();
    assert_eq!(
        (last.processed, last.remaining, last.total, last.finalized),
        (7, 0, 7, true)
    );
    assert_eq!(last.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(store.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    assert!(!store.needs_schema_migration().unwrap());
    assert_eq!(legacy_thumbnail_count(&store.conn), 0);
    let moved: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM image_thumbnails", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(moved, 7);
    for index in REDUNDANT_V2_INDEXES {
        assert!(!index_exists(&store.conn, index), "{index}");
    }
    assert!(index_exists(&store.conn, "idx_images_id_created_at"));

    let mut after = thumbnails_by_id(&store);
    let late = after.remove(after.iter().position(|(id, _)| id == "late").unwrap());
    assert_eq!(late.1, b"late thumb");
    let mut expected = expected
        .into_iter()
        .filter(|(id, _)| id != "img-5")
        .collect::<Vec<_>>();
    expected.iter_mut().find(|(id, _)| id == "img-6").unwrap().1 = b"replaced".to_vec();
    assert_eq!(after, expected);
    let integrity: String = store
        .conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let fk_violations: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(fk_violations, 0);
}

#[test]
fn compression_converts_thumbnails_in_both_layouts() {
    let store =
        VaultStore::create(Connection::open_in_memory().unwrap(), LockMode::Open, None).unwrap();
    for idx in 0..4 {
        store
            .insert_image(ImageInput {
                id: Some(&format!("img-{idx}")),
                metadata_comment_json: &metadata_with_prompt("cat"),
                image_type: "png",
                image_bytes: &vec![idx as u8; 8192],
                thumbnail_bytes: &vec![0xa0 + idx as u8; 2048],
                created_at: Some(10 + idx as i64),
            })
            .unwrap();
    }
    let expected = thumbnails_by_id(&store);
    // Two rows in the schema 2 layout, two in the schema 3 layout.
    store
        .conn
        .execute_batch(
            "UPDATE images SET
                thumbnail = (SELECT t.thumbnail FROM image_thumbnails t WHERE t.image_id = images.id),
                thumbnail_original_size =
                    (SELECT t.original_size FROM image_thumbnails t WHERE t.image_id = images.id)
             WHERE id IN ('img-0', 'img-1');
             DELETE FROM image_thumbnails WHERE image_id IN ('img-0', 'img-1');",
        )
        .unwrap();

    for algorithm in ["zstd", "none"] {
        while !store
            .compress_vault_batch(algorithm, None, 1, TEST_QUEUE_BUDGET)
            .unwrap()
            .finalized
        {}
        let codec = compression::CompressionAlgorithm::parse(algorithm)
            .unwrap()
            .codec();
        let stale: i64 = store
            .conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM image_thumbnails WHERE codec != ?1)
                      + (SELECT COUNT(*) FROM images
                         WHERE image_codec != ?1
                            OR (length(thumbnail) > 0 AND thumbnail_codec != ?1))",
                params![codec],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stale, 0, "{algorithm}");
        assert_eq!(thumbnails_by_id(&store), expected, "{algorithm}");
        let config = store.compression_config().unwrap();
        assert_eq!(
            config.original_payload_bytes,
            4 * (8192 + 2048),
            "{algorithm}"
        );
    }
}

thread_local! {
    static TRACED_SQL: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn record_sql(sql: &str) {
    TRACED_SQL.with(|traced| traced.borrow_mut().push(sql.to_owned()));
}

/// Runs `op` and returns every statement it executed, with bound parameters
/// expanded inline (legacy sqlite3_trace).
fn traced_sql(store: &mut VaultStore, op: impl FnOnce(&VaultStore)) -> Vec<String> {
    TRACED_SQL.with(|traced| traced.borrow_mut().clear());
    store.conn.trace(Some(record_sql));
    op(store);
    store.conn.trace(None);
    TRACED_SQL.with(|traced| std::mem::take(&mut *traced.borrow_mut()))
}

/// The query plan of `sql`, and how many columns its bytecode reads from the
/// `images` table b-tree (as opposed to one of its indexes).
fn images_table_reads(conn: &Connection, sql: &str) -> (String, usize) {
    let images_root: i64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE type = 'table' AND name = 'images'",
            [],
            |row| row.get(0),
        )
        .expect("images root page");
    let plan = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("prepare query plan")
        .query_map([], |row| row.get::<_, String>(3))
        .expect("query plan")
        .collect::<Result<Vec<_>, _>>()
        .expect("read query plan")
        .join("; ");
    let ops = conn
        .prepare(&format!("EXPLAIN {sql}"))
        .expect("prepare bytecode")
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .expect("query bytecode")
        .collect::<Result<Vec<_>, _>>()
        .expect("read bytecode");
    let images_cursors = ops
        .iter()
        .filter(|(opcode, _, root)| opcode == "OpenRead" && *root == images_root)
        .map(|(_, cursor, _)| *cursor)
        .collect::<Vec<_>>();
    let reads = ops
        .iter()
        .filter(|(opcode, cursor, _)| {
            matches!(opcode.as_str(), "Column" | "Rowid") && images_cursors.contains(cursor)
        })
        .count();
    (plan, reads)
}

#[test]
fn gallery_reads_never_touch_images_rows_and_always_use_an_index() {
    let mut store =
        VaultStore::create(Connection::open_in_memory().unwrap(), LockMode::Open, None).unwrap();
    let category = store.add_category("Cats").unwrap();
    let mut ids = Vec::new();
    for idx in 0..12 {
        let id = store
            .insert_image(ImageInput {
                id: None,
                metadata_comment_json: &tagged_metadata(idx),
                image_type: "png",
                image_bytes: &vec![idx as u8; 2048],
                thumbnail_bytes: &vec![0x40 + idx as u8; 256],
                created_at: Some(100 + idx as i64),
            })
            .unwrap();
        if idx % 3 == 0 {
            store.assign_image_to_category(&id, &category).unwrap();
        }
        ids.push(id);
    }
    let caption_filter = ThumbnailSummaryFilter {
        min_created_at: Some(101),
        sort: ThumbnailSummarySort::Oldest,
        category_mode: ThumbnailSummaryCategoryMode::SelectedAll,
        category_ids: vec![category.clone()],
        caption_type: Some("generic".to_string()),
        caption_text: Some("tag 1".to_string()),
        search: None,
    };
    let modes = [
        ThumbnailSummaryCategoryMode::Any,
        ThumbnailSummaryCategoryMode::Categorized,
        ThumbnailSummaryCategoryMode::Uncategorized,
        ThumbnailSummaryCategoryMode::SelectedAny,
    ];

    let statements = traced_sql(&mut store, |store| {
        for id in &ids[..3] {
            store.load_thumbnail(id).unwrap();
        }
        store.load_thumbnail_summary_by_ids(&ids, 5, 2).unwrap();
        store
            .load_filtered_thumbnail_summary(&caption_filter, 5, 0, Some(&category))
            .unwrap();
        for mode in modes {
            let filter = ThumbnailSummaryFilter {
                category_mode: mode,
                caption_type: None,
                caption_text: None,
                search: None,
                ..caption_filter.clone()
            };
            store
                .load_filtered_thumbnail_summary(&filter, 5, 0, None)
                .unwrap();
        }
        store.load_categories().unwrap();
        store.load_captions().unwrap();
        store.load_tag_summaries().unwrap();
        store.find_image_ids_by_caption("generic", "tag 1").unwrap();
        store.compression_config().unwrap();
    });
    let selects = statements
        .iter()
        .filter(|sql| sql.trim_start().to_ascii_uppercase().starts_with("SELECT"))
        .collect::<Vec<_>>();
    assert!(selects.len() > 20, "{selects:#?}");
    // Whole-table reads by design: building the link index and listing
    // categories read every row of these small tables.
    const FULL_READS: [&str; 4] = ["v2_captions", "captions", "categories", "category_images"];
    for sql in selects {
        let (plan, reads) = images_table_reads(&store.conn, sql);
        assert_eq!(reads, 0, "reads images rows: {sql}\n{plan}");
        for step in plan.split("; ") {
            let Some(scanned) = step.strip_prefix("SCAN ") else {
                continue;
            };
            let table = scanned.split(' ').next().unwrap_or_default();
            assert!(
                step.contains("INDEX") || FULL_READS.contains(&table),
                "unindexed scan of {table}: {sql}\n{plan}"
            );
        }
    }
}
