//! `.naivl` -> `.nvlhd` upgrades against frozen fixtures.
//!
//! `tests/fixtures/*.naivl` were written by the full SQLite store (before it
//! was cut down to the upgrade path), and each `*.golden.json` records every
//! read the app made of that vault after its in-place migration. A converted
//! vault must answer all of them the same.

#![cfg(feature = "legacy-import")]

use std::path::{Path, PathBuf};

use naivault_vault::legacy::{UpgradePhase, Upgrader, upgrade};
use naivault_vault::nvlhd::ReadOps;
use naivault_vault::{
    CaptionFilter, ThumbnailSummaryCategoryMode, ThumbnailSummaryFilter, ThumbnailSummarySort,
    Vault,
};
use serde_json::{Value, json};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Copies a fixture into a fresh folder; returns (folder, .naivl, .nvlhd).
fn copy_fixture(name: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join(format!("{name}.naivl"));
    std::fs::copy(fixture(&format!("{name}.naivl")), &legacy).unwrap();
    let target = dir.path().join(format!("{name}.nvlhd"));
    (dir, legacy, target)
}

fn sha_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn parse_filter(spec: &Value) -> ThumbnailSummaryFilter {
    let text = |key: &str| spec[key].as_str().map(str::to_owned);
    ThumbnailSummaryFilter {
        min_created_at: spec["min_created_at"].as_i64(),
        sort: match spec["sort"].as_str().unwrap() {
            "newest" => ThumbnailSummarySort::Newest,
            "oldest" => ThumbnailSummarySort::Oldest,
            "caption_asc" => ThumbnailSummarySort::CaptionAsc,
            _ => ThumbnailSummarySort::CaptionDesc,
        },
        category_mode: match spec["category_mode"].as_str().unwrap() {
            "any" => ThumbnailSummaryCategoryMode::Any,
            "categorized" => ThumbnailSummaryCategoryMode::Categorized,
            "uncategorized" => ThumbnailSummaryCategoryMode::Uncategorized,
            "selected_any" => ThumbnailSummaryCategoryMode::SelectedAny,
            _ => ThumbnailSummaryCategoryMode::SelectedAll,
        },
        category_ids: spec["category_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect(),
        caption: text("caption_type")
            .zip(text("caption_text"))
            .map(|(caption_type, text)| CaptionFilter { caption_type, text }),
        search: text("search"),
    }
}

/// Everything the golden file records, read from the converted vault.
fn reads(vault: &Vault, golden: &Value) -> Value {
    let summaries = golden["summaries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| {
            let filter = parse_filter(&case["filter"]);
            let offset = case["offset"].as_u64().unwrap() as usize;
            let limit = case["limit"].as_u64().unwrap() as usize;
            let page = vault
                .load_filtered_thumbnail_summary(&filter, limit, offset, None)
                .unwrap();
            json!({
                "filter": case["filter"], "offset": offset, "limit": limit,
                "rows": page.items.into_iter().map(|item| json!([
                    item.id, item.created_at, item.primary_caption, item.search_text,
                    item.categories.into_iter().map(|c| c.id).collect::<Vec<_>>(),
                ])).collect::<Vec<_>>(),
                "total": page.total,
            })
        })
        .collect::<Vec<_>>();
    let mut images = serde_json::Map::new();
    for (id, _) in vault.image_ids().unwrap() {
        let (kind, bytes, created_at) = vault.load_full_image_bytes(&id).unwrap();
        images.insert(
            id.clone(),
            json!({
                "captions": vault.load_image_captions(&id).unwrap().into_iter()
                    .map(|c| json!([c.id, c.text, c.caption_type, c.created_at]))
                    .collect::<Vec<_>>(),
                "thumbnail_sha256": vault.load_thumbnail(&id).unwrap().map(|t| sha_hex(&t)),
                "kind": kind,
                "image_sha256": sha_hex(&bytes),
                "image_len": bytes.len(),
                "created_at": created_at,
                "metadata": vault.load_image_metadata_json(&id).unwrap(),
            }),
        );
    }
    let config = vault.compression_config().unwrap();
    json!({
        "vault_id": vault.vault_id(),
        "lock_mode": vault.lock_mode().unwrap().as_str(),
        "pairing_required": vault.pairing_required().unwrap(),
        "devices": vault.list_paired_devices().unwrap().into_iter().map(|d| {
            let key = vault.paired_device_key(&d.id).unwrap().unwrap();
            json!([d.id, d.name, d.created_at, d.last_seen, sha_hex(key.as_slice())])
        }).collect::<Vec<_>>(),
        "categories": vault.load_categories().unwrap().into_iter()
            .map(|c| json!([c.id, c.title, c.created_at, c.image_count]))
            .collect::<Vec<_>>(),
        "summaries": summaries,
        "tags": vault.load_tag_summaries().unwrap().into_iter()
            .map(|t| json!([t.text, t.caption_type, t.image_ids])).collect::<Vec<_>>(),
        "tag_counts_ending_in_1": vault.load_tag_counts(|id| id.ends_with('1')).unwrap(),
        "images_with_generic_tag_1": vault.find_image_ids_by_caption("generic", "tag 1").unwrap(),
        "images": images,
        "compression": [config.algorithm, config.stored_payload_bytes, config.original_payload_bytes],
    })
}

/// The `.naivl` store sorted oldest-first images created in the same
/// second by id descending; NVLHD's `Sort::Oldest` is the exact reverse of
/// `Newest` (ties by id ascending, one index walked backwards). Ties among
/// random ids mean nothing, so each oldest-first case is rebuilt from the
/// golden's full list (same filter, offset 0) in the new tie order.
fn oldest_ties_by_id(golden: &mut Value) {
    let summaries = golden["summaries"].as_array().unwrap().clone();
    for case in golden["summaries"].as_array_mut().unwrap() {
        if case["filter"]["sort"] != "oldest" {
            continue;
        }
        let full = summaries
            .iter()
            .find(|other| {
                other["filter"] == case["filter"]
                    && other["offset"] == 0
                    && other["rows"].as_array().unwrap().len() as u64
                        == other["total"].as_u64().unwrap()
            })
            .expect("an unpaged case for every oldest-first filter");
        let mut rows = full["rows"].as_array().unwrap().clone();
        rows.sort_by(|a, b| {
            (a[1].as_i64(), a[0].as_str()).cmp(&(b[1].as_i64(), b[0].as_str()))
        });
        let offset = case["offset"].as_u64().unwrap() as usize;
        let limit = case["limit"].as_u64().unwrap() as usize;
        case["rows"] = Value::Array(rows.into_iter().skip(offset).take(limit).collect());
    }
}

fn assert_matches_golden(name: &str, vault: &Vault) {
    let golden: Value =
        serde_json::from_slice(&std::fs::read(fixture(&format!("{name}.golden.json"))).unwrap())
            .unwrap();
    let mut golden = golden;
    let mut actual = reads(vault, &golden);
    if name.starts_with("v1") {
        // The v1 -> v2 backfill mints tag ids and creation times when it
        // runs; only text and type are stable.
        for value in [&mut golden, &mut actual] {
            for image in value["images"].as_object_mut().unwrap().values_mut() {
                for caption in image["captions"].as_array_mut().unwrap() {
                    *caption = json!([caption[1], caption[2]]);
                }
            }
        }
    }
    oldest_ties_by_id(&mut golden);
    for key in golden.as_object().unwrap().keys() {
        assert_eq!(actual[key], golden[key], "{name}: {key} differs");
    }
    let report = vault
        .container()
        .check(naivault_vault::nvlhd::CheckDepth::Deep)
        .unwrap();
    assert!(report.is_clean(), "{name}: {:?}", report.problems);
}

fn upgrade_fixture(
    name: &str,
    password: Option<&str>,
) -> (tempfile::TempDir, PathBuf, Vec<UpgradePhase>) {
    let (dir, legacy, target) = copy_fixture(name);
    let mut phases = Vec::new();
    let written = upgrade(&legacy, password, &target, |batch| phases.push(batch.phase)).unwrap();
    assert_eq!(written, target);
    assert_eq!(phases.last(), Some(&UpgradePhase::Done));
    assert!(!dir.path().join(format!("{name}.nvlhd.partial")).exists());
    (dir, target, phases)
}

#[test]
fn schema_3_compressed_vault_upgrades_with_identical_reads() {
    let (_dir, target, phases) = upgrade_fixture("v3-open-zstd", None);
    assert!(!phases.contains(&UpgradePhase::Migrating));
    let mut vault = Vault::open(&target, None).unwrap();
    assert_matches_golden("v3-open-zstd", &vault);

    // The converted vault takes writes like any other.
    let category = vault.add_category("New").unwrap();
    vault.assign_image_to_category("img-3", &category).unwrap();
    assert!(vault.delete_image("img-0").unwrap());
    assert_eq!(vault.image_count().unwrap(), 10);
}

#[test]
fn password_vault_keeps_its_password_and_id() {
    let (dir, legacy, target) = copy_fixture("v3-password");
    assert!(Upgrader::open(&legacy, Some("wrong"), &target).is_err());
    assert!(Upgrader::open(&legacy, None, &target).is_err());
    drop(dir);
    let (_dir, target, _) = upgrade_fixture("v3-password", Some("hunter2"));
    assert!(Vault::open(&target, None).is_err());
    assert!(Vault::open(&target, Some("wrong")).is_err());
    let vault = Vault::open(&target, Some("hunter2")).unwrap();
    assert_matches_golden("v3-password", &vault);
}

#[test]
fn schema_2_vault_migrates_in_place_then_upgrades() {
    let (_dir, target, phases) = upgrade_fixture("v2-open", None);
    assert!(phases.contains(&UpgradePhase::Migrating));
    assert_matches_golden("v2-open", &Vault::open(&target, None).unwrap());
}

#[test]
fn schema_1_vault_upgrades() {
    let (_dir, target, phases) = upgrade_fixture("v1-open", None);
    assert!(phases.contains(&UpgradePhase::Migrating));
    assert_matches_golden("v1-open", &Vault::open(&target, None).unwrap());
}

#[test]
fn swift_made_vaults_upgrade() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/swift-vaults");
    for (name, password) in [("vault-locked", Some("123456")), ("vault-unlocked", None)] {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join(format!("{name}.naivl"));
        std::fs::copy(root.join(format!("{name}.naivl")), &legacy).unwrap();
        let target = dir.path().join(format!("{name}.nvlhd"));
        upgrade(&legacy, password, &target, |_| {}).unwrap();
        let vault = Vault::open(&target, password).unwrap();
        assert_eq!(vault.image_count().unwrap(), 2);
        let titles = vault
            .load_categories()
            .unwrap()
            .into_iter()
            .map(|c| c.title)
            .collect::<Vec<_>>();
        assert!(titles.contains(&"category1".to_owned()), "{titles:?}");
    }
}

#[cfg(unix)]
#[test]
fn read_only_source_is_upgraded_from_a_temporary_copy() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("ro");
    std::fs::create_dir(&source_dir).unwrap();
    let legacy = source_dir.join("v2-open.naivl");
    std::fs::copy(fixture("v2-open.naivl"), &legacy).unwrap();
    let target = dir.path().join("v2-open.nvlhd");
    let before = std::fs::read(&legacy).unwrap();
    std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&source_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let result = upgrade(&legacy, None, &target, |_| {});
    std::fs::set_permissions(&source_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o644)).unwrap();
    result.unwrap();
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
    assert_matches_golden("v2-open", &Vault::open(&target, None).unwrap());
}

#[test]
fn interrupted_upgrade_resumes() {
    let (dir, legacy, target) = copy_fixture("v3-open-zstd");
    let mut upgrader = Upgrader::open(&legacy, None, &target).unwrap();
    let mut copied = 0;
    while copied < 6 {
        let batch = upgrader.step(2).unwrap();
        assert_eq!(batch.phase, UpgradePhase::Converting);
        copied = batch.processed;
    }
    drop(upgrader);
    let partial = dir.path().join("v3-open-zstd.nvlhd.partial");
    assert!(partial.exists());
    assert!(!target.exists());
    // A partial container is never offered as a vault.
    assert!(Vault::open(&partial, None).is_err());

    let mut steps = 0;
    upgrade(&legacy, None, &target, |batch| {
        if batch.phase == UpgradePhase::Converting {
            steps += 1;
        }
    })
    .unwrap();
    assert_eq!(steps, 1);
    assert_matches_golden("v3-open-zstd", &Vault::open(&target, None).unwrap());
}

#[test]
fn existing_target_is_refused() {
    let (_dir, legacy, target) = copy_fixture("v3-open-zstd");
    std::fs::write(&target, b"something").unwrap();
    assert!(upgrade(&legacy, None, &target, |_| {}).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"something");
}
