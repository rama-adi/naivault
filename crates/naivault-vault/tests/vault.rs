//! The NVLHD vault through its public API.

use naivault_vault::{
    ImageInput, KdfParams, LockMode, StoreError, ThumbnailSummaryCategoryMode,
    ThumbnailSummaryFilter, ThumbnailSummarySort, Vault,
};

fn metadata(prompt: &str, chara: &str) -> String {
    serde_json::json!({
        "prompt": prompt,
        "uc": "lowres",
        "v4_prompt": { "caption": {
            "base_caption": prompt,
            "char_captions": [{ "char_caption": chara }]
        } },
        "v4_negative_prompt": { "caption": {
            "base_caption": "lowres",
            "char_captions": [{ "char_caption": "extra arms" }]
        } }
    })
    .to_string()
}

fn payload(seed: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|index| ((index / 5 + seed * 17) % 241) as u8)
        .collect()
}

fn insert(vault: &Vault, id: &str, prompt: &str, created_at: i64) {
    vault
        .insert_image(ImageInput {
            id: Some(id),
            metadata_comment_json: &metadata(prompt, "solo"),
            image_type: "image/png",
            image_bytes: &payload(created_at as usize, 120_000),
            thumbnail_bytes: &payload(created_at as usize + 1, 12_000),
            created_at: Some(created_at),
        })
        .unwrap();
}

fn filter() -> ThumbnailSummaryFilter {
    ThumbnailSummaryFilter {
        min_created_at: None,
        sort: ThumbnailSummarySort::Newest,
        category_mode: ThumbnailSummaryCategoryMode::Any,
        category_ids: Vec::new(),
        caption: None,
        search: None,
    }
}

#[test]
fn images_tags_and_categories() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path().join("v.nvlhd"), LockMode::Open, None).unwrap();
    insert(&vault, "a", "Cat, blue sky", 1);
    insert(&vault, "b", "dog, Blue Sky", 2);
    let cats = vault.add_category("Cats").unwrap();
    vault.assign_image_to_category("a", &cats).unwrap();

    let page = vault
        .load_filtered_thumbnail_summary(&filter(), 10, 0, None)
        .unwrap();
    let ids = page
        .items
        .iter()
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["b", "a"]);
    // The first generic tag in tag order (newest, then last inserted).
    assert_eq!(page.items[1].primary_caption.as_deref(), Some("blue sky"));
    assert!(page.items[1].search_text.contains("cats"));
    assert_eq!(page.items[1].categories[0].title, "Cats");

    let captions = vault.load_image_captions("a").unwrap();
    let types = captions
        .iter()
        .map(|c| c.caption_type.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        [
            "chara",
            "chara_undesired",
            "generic",
            "generic",
            "undesired"
        ]
    );
    assert_eq!(
        vault
            .find_image_ids_by_caption("generic", "blue sky")
            .unwrap(),
        ["b", "a"]
    );

    let summaries = vault.load_tag_summaries().unwrap();
    let blue = summaries.iter().find(|tag| tag.text == "blue sky").unwrap();
    assert_eq!(blue.image_ids, ["a", "b"]);

    // Deleting an image drops only the tags nobody else uses.
    assert!(vault.delete_image("a").unwrap());
    assert!(!vault.delete_image("a").unwrap());
    let texts = vault
        .load_tag_summaries()
        .unwrap()
        .into_iter()
        .map(|tag| tag.text)
        .collect::<Vec<_>>();
    assert!(!texts.contains(&"cat".to_owned()));
    assert!(texts.contains(&"blue sky".to_owned()));
    assert!(
        vault
            .container()
            .find_tag("generic", "cat")
            .unwrap()
            .is_none()
    );
    assert_eq!(vault.load_categories().unwrap()[0].image_count, Some(0));
    assert!(vault.delete_category(&cats).unwrap());
    assert!(vault.load_categories().unwrap().is_empty());

    assert!(vault.update_thumbnail("b", b"new thumb").unwrap());
    assert!(!vault.update_thumbnail("missing", b"x").unwrap());
    assert_eq!(vault.load_thumbnail("b").unwrap().unwrap(), b"new thumb");
    assert!(vault.load_thumbnail("missing").unwrap().is_none());
    assert!(matches!(
        vault.load_full_image_bytes("missing"),
        Err(StoreError::NotFound(_))
    ));
    let (kind, bytes, created) = vault.load_full_image_bytes("b").unwrap();
    assert_eq!((kind.as_str(), created), ("image/png", 2));
    assert_eq!(bytes, payload(2, 120_000));
}

#[test]
fn devices_settings_and_ids_persist() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.nvlhd");
    let vault = Vault::create_with_kdf(
        &path,
        LockMode::MasterPassword,
        Some("pw"),
        KdfParams {
            memory_cost_kib: 64,
            time_cost: 1,
            parallelism: 1,
        },
    )
    .unwrap();
    let id = vault.vault_id();
    assert_eq!(id.len(), 22);
    vault.add_paired_device("dev", "Laptop", &[3; 32]).unwrap();
    vault.set_pairing_required(true).unwrap();
    for index in 1..naivault_vault::MAX_PAIRED_DEVICES {
        vault
            .add_paired_device(&format!("d{index}"), "x", &[1; 32])
            .unwrap();
    }
    assert!(matches!(
        vault.add_paired_device("one-more", "x", &[1; 32]),
        Err(StoreError::InvalidMetadata(_))
    ));
    drop(vault);

    let vault = Vault::open(&path, Some("pw")).unwrap();
    assert_eq!(vault.vault_id(), id);
    assert_eq!(vault.lock_mode().unwrap(), LockMode::MasterPassword);
    assert!(vault.pairing_required().unwrap());
    assert_eq!(*vault.paired_device_key("dev").unwrap().unwrap(), [3; 32]);
    vault.touch_paired_device("dev").unwrap();
    assert!(vault.remove_paired_device("dev").unwrap());
    assert!(vault.paired_device_key("dev").unwrap().is_none());
    // Nothing secret is visible in the file.
    drop(vault);
    let raw = std::fs::read(&path).unwrap();
    assert!(!raw.windows(6).any(|w| w == b"Laptop"));
}

#[test]
fn compression_rewrites_in_place_and_compacts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.nvlhd");
    let vault = Vault::create(&path, LockMode::Open, None).unwrap();
    for index in 0..30 {
        insert(&vault, &format!("i{index}"), &format!("tag {index}"), index);
    }
    let before = vault.container().file_size().unwrap();
    let config = vault.compression_config().unwrap();
    assert_eq!(config.algorithm, "none");
    assert_eq!(config.original_payload_bytes, config.stored_payload_bytes);

    let mut batches = 0;
    let last = loop {
        let batch = vault
            .compress_vault_batch("zstd", Some(before as i64), 4, 1 << 30)
            .unwrap();
        batches += 1;
        assert!(batch.queued_items <= 4);
        if batch.finalized {
            break batch;
        }
    };
    assert!(batches >= 8);
    assert_eq!((last.processed, last.remaining, last.total), (30, 0, 30));
    let config = vault.compression_config().unwrap();
    assert_eq!(config.algorithm, "zstd");
    assert_eq!(config.original_vault_size, Some(before as i64));
    assert!(config.stored_payload_bytes * 4 < config.original_payload_bytes);
    let after = vault.container().file_size().unwrap();
    // What remains is mostly the first index extent and one segment.
    assert!(after * 2 < before, "{after} vs {before}");
    for index in 0..30 {
        let id = format!("i{index}");
        assert_eq!(
            vault.load_full_image_bytes(&id).unwrap().1,
            payload(index, 120_000)
        );
        assert_eq!(
            vault.load_thumbnail(&id).unwrap().unwrap(),
            payload(index + 1, 12_000)
        );
    }
    let report = vault.container().check(true).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);

    // New images use the configured codec; going back to none works too.
    insert(&vault, "late", "late", 99);
    while !vault
        .compress_vault_batch("none", None, 100, 1 << 30)
        .unwrap()
        .finalized
    {}
    let config = vault.compression_config().unwrap();
    assert_eq!(config.original_payload_bytes, config.stored_payload_bytes);
    assert_eq!(
        vault.load_full_image_bytes("late").unwrap().1,
        payload(99, 120_000)
    );
    drop(vault);
    let vault = Vault::open(&path, None).unwrap();
    let report = vault.container().check(true).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn tag_rebuild_reindexes_from_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path().join("t.nvlhd"), LockMode::Open, None).unwrap();
    for index in 0..7 {
        insert(
            &vault,
            &format!("i{index}"),
            &format!("tag {}, shared", index % 3),
            index,
        );
    }
    let expected = vault.load_tag_summaries().unwrap();
    // Break the index: drop every tag.
    vault.container().write(|tx| tx.clear_tags()).unwrap();
    assert!(vault.load_tag_summaries().unwrap().is_empty());

    let mut batches = 0;
    loop {
        let batch = vault.rebuild_tags_batch(3).unwrap();
        batches += 1;
        if batch.finalized {
            assert_eq!((batch.processed, batch.total), (7, 7));
            break;
        }
    }
    assert_eq!(batches, 3);
    let rebuilt = vault.load_tag_summaries().unwrap();
    let key = |tags: &[naivault_vault::TagSummaryRecord]| {
        let mut out = tags
            .iter()
            .map(|t| (t.text.clone(), t.caption_type.clone(), t.image_ids.clone()))
            .collect::<Vec<_>>();
        out.sort();
        out
    };
    assert_eq!(key(&rebuilt), key(&expected));
    assert!(!vault.cancel_tag_rebuild().unwrap());
    vault.rebuild_tags_batch(2).unwrap();
    assert!(vault.cancel_tag_rebuild().unwrap());
}

#[test]
fn one_session_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("l.nvlhd");
    let vault = Vault::create(&path, LockMode::Open, None).unwrap();
    assert!(matches!(Vault::open(&path, None), Err(StoreError::Locked)));
    drop(vault);
    Vault::open(&path, None).unwrap();
}

#[test]
fn app_id_is_stamped_and_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let vault_path = dir.path().join("naivault.nvlhd");
    let vault = Vault::create(&vault_path, LockMode::Open, None).unwrap();
    assert_eq!(
        vault.container().app_id().unwrap(),
        naivault_vault::NAIVAULT_APP_ID
    );
    drop(vault);
    assert_eq!(
        naivault_vault::nvlhd::Container::peek(&vault_path)
            .unwrap()
            .app_id,
        naivault_vault::NAIVAULT_APP_ID
    );
    assert_eq!(
        naivault_vault::inspect(&vault_path).unwrap(),
        naivault_vault::VaultFileKind::Container
    );

    let other_path = dir.path().join("other.nvlhd");
    let other = naivault_vault::nvlhd::Container::create(
        &other_path,
        naivault_vault::nvlhd::NewKey::Open,
        naivault_vault::nvlhd::CreateOptions {
            app_id: naivault_vault::nvlhd::app_id_from_str("OTHER-APP").unwrap(),
            ..naivault_vault::nvlhd::CreateOptions::default()
        },
    )
    .unwrap();
    drop(other);

    assert_eq!(
        naivault_vault::inspect(&other_path).unwrap(),
        naivault_vault::VaultFileKind::Other
    );
    assert!(matches!(
        Vault::open(&other_path, None),
        Err(StoreError::Container(
            naivault_vault::nvlhd::Error::AppIdMismatch
        ))
    ));
}
