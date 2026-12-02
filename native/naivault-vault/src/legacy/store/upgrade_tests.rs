//! `.naivl` -> `.nvlhd` upgrades: every read the app makes must answer the
//! same from the converted vault as from the original.

use super::tests::downgrade_to_v2_layout;
use super::*;
use crate::legacy::convert::{UpgradePhase, Upgrader, upgrade};
use crate::{ThumbnailSummaryFilter, Vault};

const FAST_KDF: KdfParams = KdfParams {
    memory_cost_kib: 64,
    time_cost: 1,
    parallelism: 1,
};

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

fn payload(seed: usize, len: usize) -> Vec<u8> {
    // Compressible but not trivial.
    (0..len)
        .map(|index| ((index / 7 + seed * 13) % 251) as u8)
        .collect()
}

/// A schema 3 vault with images, categories, devices and settings.
fn populate(store: &VaultStore, images: usize) -> Vec<String> {
    let cats = store.add_category("Cats").unwrap();
    let dogs = store.add_category("Dogs").unwrap();
    let mut ids = Vec::new();
    for index in 0..images {
        let id = format!("img-{index}");
        store
            .insert_image(ImageInput {
                id: Some(&id),
                metadata_comment_json: &tagged_metadata(index),
                image_type: "image/png",
                image_bytes: &payload(index, 70_000 + index * 997),
                thumbnail_bytes: &payload(index + 1000, 9_000 + index * 31),
                created_at: Some(1_000 + (index as i64 % 4)),
            })
            .unwrap();
        if index % 2 == 0 {
            store.assign_image_to_category(&id, &cats).unwrap();
        }
        if index % 3 == 0 {
            store.assign_image_to_category(&id, &dogs).unwrap();
        }
        ids.push(id);
    }
    store
        .add_paired_device("dev-1", "Laptop", &[7; 32])
        .unwrap();
    store.add_paired_device("dev-2", "Phone", &[8; 32]).unwrap();
    store.touch_paired_device("dev-2").unwrap();
    store.set_pairing_required(true).unwrap();
    ids
}

fn all_filters() -> Vec<ThumbnailSummaryFilter> {
    let base = ThumbnailSummaryFilter {
        min_created_at: None,
        sort: ThumbnailSummarySort::Newest,
        category_mode: ThumbnailSummaryCategoryMode::Any,
        category_ids: Vec::new(),
        caption_type: None,
        caption_text: None,
        search: None,
    };
    let mut filters = Vec::new();
    for sort in [
        ThumbnailSummarySort::Newest,
        ThumbnailSummarySort::Oldest,
        ThumbnailSummarySort::CaptionAsc,
        ThumbnailSummarySort::CaptionDesc,
    ] {
        filters.push(ThumbnailSummaryFilter {
            sort,
            ..base.clone()
        });
    }
    for mode in [
        ThumbnailSummaryCategoryMode::Categorized,
        ThumbnailSummaryCategoryMode::Uncategorized,
    ] {
        filters.push(ThumbnailSummaryFilter {
            category_mode: mode,
            ..base.clone()
        });
    }
    filters.push(ThumbnailSummaryFilter {
        search: Some("tag 1".into()),
        ..base.clone()
    });
    filters.push(ThumbnailSummaryFilter {
        search: Some("DOG".into()),
        sort: ThumbnailSummarySort::CaptionAsc,
        ..base.clone()
    });
    filters.push(ThumbnailSummaryFilter {
        caption_type: Some("chara".into()),
        caption_text: Some("solo".into()),
        min_created_at: Some(1_002),
        ..base.clone()
    });
    filters
}

type SummaryRow = (String, i64, Option<String>, String, Vec<String>);

fn summary_rows(page: ThumbnailSummaryPage) -> (Vec<SummaryRow>, usize) {
    (
        page.items
            .into_iter()
            .map(|item| {
                (
                    item.id,
                    item.created_at,
                    item.primary_caption,
                    item.search_text,
                    item.categories.into_iter().map(|c| c.id).collect(),
                )
            })
            .collect(),
        page.total,
    )
}

fn assert_same_reads(legacy: &VaultStore, vault: &Vault) {
    assert_eq!(legacy.vault_id(), vault.vault_id());
    assert_eq!(legacy.lock_mode().unwrap(), vault.lock_mode().unwrap());
    assert_eq!(
        legacy.pairing_required().unwrap(),
        vault.pairing_required().unwrap()
    );
    assert_eq!(
        legacy.list_paired_devices().unwrap(),
        vault.list_paired_devices().unwrap()
    );
    for device in legacy.list_paired_devices().unwrap() {
        assert_eq!(
            *legacy.paired_device_key(&device.id).unwrap().unwrap(),
            *vault.paired_device_key(&device.id).unwrap().unwrap()
        );
    }
    let categories = |records: Vec<CategoryRecord>| {
        records
            .into_iter()
            .map(|c| (c.id, c.title, c.created_at, c.image_count))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        categories(legacy.load_categories().unwrap()),
        categories(vault.load_categories().unwrap())
    );
    let category_ids = legacy
        .load_categories()
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect::<Vec<_>>();
    let mut filters = all_filters();
    filters.push(ThumbnailSummaryFilter {
        category_mode: ThumbnailSummaryCategoryMode::SelectedAll,
        category_ids: category_ids.clone(),
        ..filters[0].clone()
    });
    filters.push(ThumbnailSummaryFilter {
        category_mode: ThumbnailSummaryCategoryMode::SelectedAny,
        category_ids,
        ..filters[0].clone()
    });
    for filter in &filters {
        for (offset, limit) in [(0, 1000), (3, 4)] {
            assert_eq!(
                summary_rows(
                    legacy
                        .load_filtered_thumbnail_summary(filter, limit, offset, None)
                        .unwrap()
                ),
                summary_rows(
                    vault
                        .load_filtered_thumbnail_summary(filter, limit, offset, None)
                        .unwrap()
                ),
                "{filter:?}"
            );
        }
    }
    let tags = |records: Vec<TagSummaryRecord>| {
        records
            .into_iter()
            .map(|t| (t.text, t.caption_type, t.image_ids))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        tags(legacy.load_tag_summaries().unwrap()),
        tags(vault.load_tag_summaries().unwrap())
    );
    assert_eq!(
        legacy.load_tag_counts(|id| id.ends_with('1')).unwrap(),
        vault.load_tag_counts(|id| id.ends_with('1')).unwrap()
    );
    assert_eq!(
        legacy
            .find_image_ids_by_caption("generic", "tag 1")
            .unwrap(),
        vault.find_image_ids_by_caption("generic", "tag 1").unwrap()
    );
    for id in legacy.export_image_ids().unwrap() {
        let captions = |records: Vec<CaptionRecord>| {
            records
                .into_iter()
                .map(|c| (c.id, c.text, c.caption_type, c.created_at))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            captions(legacy.load_image_captions(&id).unwrap()),
            captions(vault.load_image_captions(&id).unwrap())
        );
        assert_eq!(
            legacy.load_thumbnail(&id).unwrap(),
            vault.load_thumbnail(&id).unwrap()
        );
        assert_eq!(
            legacy.load_full_image_bytes(&id).unwrap(),
            vault.load_full_image_bytes(&id).unwrap()
        );
        assert_eq!(
            legacy.load_image_metadata_json(&id).unwrap(),
            vault.load_image_metadata_json(&id).unwrap()
        );
    }
    let (old, new) = (
        legacy.compression_config().unwrap(),
        vault.compression_config().unwrap(),
    );
    assert_eq!(old.algorithm, new.algorithm);
    assert_eq!(old.stored_payload_bytes, new.stored_payload_bytes);
    assert_eq!(old.original_payload_bytes, new.original_payload_bytes);
}

fn reopen_legacy(path: &std::path::Path, password: Option<&str>) -> VaultStore {
    VaultStore::unlock(Connection::open(path).unwrap(), password).unwrap()
}

#[test]
fn schema_3_vault_upgrades_with_identical_reads() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("vault.naivl");
    let target = dir.path().join("vault.nvlhd");
    let store = VaultStore::create(
        Connection::open(&legacy_path).unwrap(),
        LockMode::Open,
        None,
    )
    .unwrap();
    populate(&store, 17);
    // Compressed payloads are copied as stored.
    while !store
        .compress_vault_batch("zstd", Some(1), 5, 1 << 30)
        .unwrap()
        .finalized
    {}
    drop(store);

    let mut phases = Vec::new();
    let written = upgrade(&legacy_path, None, &target, |batch| {
        phases.push(batch.phase)
    })
    .unwrap();
    assert_eq!(written, target);
    assert!(!phases.contains(&UpgradePhase::Migrating));
    assert_eq!(phases.last(), Some(&UpgradePhase::Done));
    assert!(target.exists());
    assert!(!dir.path().join("vault.nvlhd.partial").exists());

    let legacy = reopen_legacy(&legacy_path, None);
    let vault = Vault::open(&target, None).unwrap();
    assert_same_reads(&legacy, &vault);
    let report = vault.container().check(true).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);

    // The converted vault takes writes like any other.
    let category = vault.add_category("New").unwrap();
    let id = vault
        .insert_image(ImageInput {
            id: None,
            metadata_comment_json: &tagged_metadata(99),
            image_type: "image/png",
            image_bytes: &payload(99, 50_000),
            thumbnail_bytes: &payload(98, 4_000),
            created_at: Some(5_000),
        })
        .unwrap();
    vault.assign_image_to_category(&id, &category).unwrap();
    assert!(vault.delete_image("img-0").unwrap());
    assert_eq!(
        vault.load_full_image_bytes(&id).unwrap().1,
        payload(99, 50_000)
    );
    assert_eq!(vault.image_count().unwrap(), 17);
}

#[test]
fn password_vault_keeps_its_password_and_id() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("locked.naivl");
    let target = dir.path().join("locked.nvlhd");
    let store = VaultStore::create_with_kdf(
        Connection::open(&legacy_path).unwrap(),
        LockMode::MasterPassword,
        Some("hunter2"),
        FAST_KDF,
    )
    .unwrap();
    populate(&store, 4);
    drop(store);
    assert!(Upgrader::open(&legacy_path, Some("wrong"), &target).is_err());
    upgrade(&legacy_path, Some("hunter2"), &target, |_| {}).unwrap();

    assert!(matches!(
        Vault::open(&target, None),
        Err(StoreError::MissingPassword)
    ));
    assert!(matches!(
        Vault::open(&target, Some("wrong")),
        Err(StoreError::Crypto)
    ));
    let vault = Vault::open(&target, Some("hunter2")).unwrap();
    let legacy = reopen_legacy(&legacy_path, Some("hunter2"));
    assert_same_reads(&legacy, &vault);
}

#[test]
fn schema_2_vault_migrates_in_place_then_upgrades() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("v2.naivl");
    let target = dir.path().join("v2.nvlhd");
    let store = VaultStore::create(
        Connection::open(&legacy_path).unwrap(),
        LockMode::Open,
        None,
    )
    .unwrap();
    populate(&store, 9);
    downgrade_to_v2_layout(&store.conn);
    drop(store);
    assert_eq!(
        reopen_legacy(&legacy_path, None).schema_version().unwrap(),
        2
    );

    let mut phases = Vec::new();
    upgrade(&legacy_path, None, &target, |batch| {
        phases.push(batch.phase)
    })
    .unwrap();
    assert!(phases.contains(&UpgradePhase::Migrating));
    let legacy = reopen_legacy(&legacy_path, None);
    // Migrated in place to v3 with back-compat 1: older builds still open it.
    assert_eq!(legacy.schema_version().unwrap(), 3);
    assert_eq!(legacy.backcompat_target().unwrap(), Some(1));
    assert_same_reads(&legacy, &Vault::open(&target, None).unwrap());
}

#[test]
fn schema_1_vault_upgrades() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("v1.naivl");
    let target = dir.path().join("v1.nvlhd");
    let store = VaultStore::create(
        Connection::open(&legacy_path).unwrap(),
        LockMode::Open,
        None,
    )
    .unwrap();
    crate::legacy::schema::write_backcompat_target(&store.conn, Some(1)).unwrap();
    populate(&store, 5);
    store
        .conn
        .execute_batch(
            "DELETE FROM v2_image_metadata;
             DELETE FROM v2_image_captions;
             DELETE FROM v2_captions;
             DELETE FROM vault_metadata WHERE key IN ('schema_version', 'backcompat_target');",
        )
        .unwrap();
    drop(store);
    assert_eq!(
        reopen_legacy(&legacy_path, None).schema_version().unwrap(),
        1
    );

    upgrade(&legacy_path, None, &target, |_| {}).unwrap();
    let legacy = reopen_legacy(&legacy_path, None);
    let vault = Vault::open(&target, None).unwrap();
    assert_same_reads(&legacy, &vault);
    // The v1 backfill produced lossy metadata with the captions.
    assert!(!vault.load_tag_summaries().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn read_only_source_is_upgraded_from_a_temporary_copy() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("ro");
    std::fs::create_dir(&source_dir).unwrap();
    let legacy_path = source_dir.join("ro.naivl");
    let target = dir.path().join("ro.nvlhd");
    let store = VaultStore::create(
        Connection::open(&legacy_path).unwrap(),
        LockMode::Open,
        None,
    )
    .unwrap();
    populate(&store, 6);
    downgrade_to_v2_layout(&store.conn);
    drop(store);
    let before = std::fs::read(&legacy_path).unwrap();
    std::fs::set_permissions(&legacy_path, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&source_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let result = upgrade(&legacy_path, None, &target, |_| {});
    std::fs::set_permissions(&source_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&legacy_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    result.unwrap();
    assert_eq!(std::fs::read(&legacy_path).unwrap(), before);
    let vault = Vault::open(&target, None).unwrap();
    assert_eq!(vault.image_count().unwrap(), 6);
    let report = vault.container().check(true).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn interrupted_upgrade_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("resume.naivl");
    let target = dir.path().join("resume.nvlhd");
    let store = VaultStore::create(
        Connection::open(&legacy_path).unwrap(),
        LockMode::Open,
        None,
    )
    .unwrap();
    populate(&store, 12);
    drop(store);

    let mut upgrader = Upgrader::open(&legacy_path, None, &target).unwrap();
    let mut copied = 0;
    while copied < 6 {
        let batch = upgrader.step(2).unwrap();
        assert_eq!(batch.phase, UpgradePhase::Converting);
        copied = batch.processed;
    }
    drop(upgrader);
    assert!(dir.path().join("resume.nvlhd.partial").exists());
    assert!(!target.exists());
    // A partial container is never offered as a vault.
    assert!(Vault::open(dir.path().join("resume.nvlhd.partial"), None).is_err());

    let mut steps = 0;
    upgrade(&legacy_path, None, &target, |batch| {
        if batch.phase == UpgradePhase::Converting {
            steps += 1;
        }
    })
    .unwrap();
    assert_eq!(steps, 1);
    let legacy = reopen_legacy(&legacy_path, None);
    assert_same_reads(&legacy, &Vault::open(&target, None).unwrap());
}

#[test]
fn existing_target_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("a.naivl");
    let target = dir.path().join("a.nvlhd");
    drop(
        VaultStore::create(
            Connection::open(&legacy_path).unwrap(),
            LockMode::Open,
            None,
        )
        .unwrap(),
    );
    std::fs::write(&target, b"something").unwrap();
    assert!(upgrade(&legacy_path, None, &target, |_| {}).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"something");
}
