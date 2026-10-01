use super::*;
use std::path::Path;
use tempfile::tempdir;

fn metadata() -> String {
    serde_json::json!({
        "prompt": "fallback prompt",
        "prompt_structure": {
            "caption": {
                "base_caption": "cat, blue sky",
                "char_captions": [{ "char_caption": "white dress" }]
            }
        }
    })
    .to_string()
}

#[test]
fn create_open_password_failure_and_close() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("vault.naivl");
    let vault = NativeVaultStore::create_vault(
        path.to_string_lossy().to_string(),
        "password".to_string(),
        Some("secret".to_string()),
    )
    .unwrap();
    vault.close().unwrap();

    let error = match NativeVaultStore::open_vault(
        path.to_string_lossy().to_string(),
        Some("wrong".to_string()),
    ) {
        Ok(_) => panic!("wrong password unexpectedly opened vault"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("wrong_password:"));

    let reopened = NativeVaultStore::open_vault(
        path.to_string_lossy().to_string(),
        Some("secret".to_string()),
    )
    .unwrap();
    reopened.close().unwrap();
    let error = match reopened.load_tag_summaries() {
        Ok(_) => panic!("closed vault unexpectedly loaded tags"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("closed_session:"));
}

#[test]
fn create_over_an_existing_vault_replaces_it_with_an_empty_one() {
    let dir = tempdir().unwrap();
    let path = seeded_vault_path(&dir);
    // Leftovers of a crashed session must not be replayed into the new file.
    let stale_wal = format!("{path}-wal");
    std::fs::write(&stale_wal, b"stale write-ahead log").unwrap();

    let vault =
        NativeVaultStore::create_vault(path.clone(), "password".to_string(), Some("new".into()))
            .unwrap();
    assert_eq!(vault.load_thumbnail_page(10, 0, None).unwrap().total, 0);
    let wal_now = std::fs::read(&stale_wal).unwrap_or_default();
    assert!(!wal_now.starts_with(b"stale"), "the stale -wal was removed");
    vault.close().unwrap();
    assert!(!Path::new(&stale_wal).exists());

    let error = match NativeVaultStore::open_vault(path.clone(), None) {
        Ok(_) => panic!("the replaced open vault still opened without a password"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("missing_password:"));
    let reopened = NativeVaultStore::open_vault(path, Some("new".into())).unwrap();
    assert_eq!(reopened.load_thumbnail_page(10, 0, None).unwrap().total, 0);
    assert!(reopened.load_categories().unwrap().is_empty());
    assert!(!reopened.needs_schema_migration().unwrap());
    reopened.close().unwrap();
}

#[cfg(unix)]
#[test]
fn read_only_vaults_fail_with_read_only_vault() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let path = seeded_vault_path(&dir);
    // A schema 2 vault: opening it creates the schema 3 thumbnail table.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "UPDATE images SET thumbnail = (SELECT t.thumbnail FROM image_thumbnails t
                                        WHERE t.image_id = images.id);
         DROP TABLE image_thumbnails;
         UPDATE vault_metadata SET value = CAST('2' AS BLOB) WHERE key = 'schema_version';",
    )
    .unwrap();
    drop(conn);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        return; // Running as root: permissions are not enforced.
    }

    let error = match NativeVaultStore::open_vault(path.clone(), None) {
        Ok(_) => panic!("a read-only schema 2 vault opened"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("read_only_vault:"), "{}", error.reason);

    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let error = match NativeVaultStore::create_vault(
        locked.join("new.naivl").to_string_lossy().to_string(),
        "open".to_string(),
        None,
    ) {
        Ok(_) => panic!("created a vault in a read-only folder"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("read_only_vault:"), "{}", error.reason);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Writes go over HTTP now, so the fixture is seeded straight through the
/// core store, as the server's write routes would.
fn seeded_vault_path(dir: &tempfile::TempDir) -> String {
    let path = dir.path().join("vault.naivl");
    let conn = rusqlite::Connection::open(&path).unwrap();
    core::configure_connection(&conn).unwrap();
    let store = core::VaultStore::create(conn, core::LockMode::Open, None).unwrap();
    store
        .insert_image(core::ImageInput {
            id: Some("image-1"),
            metadata_comment_json: &metadata(),
            image_type: "image/png",
            image_bytes: &[1, 2, 3, 4],
            thumbnail_bytes: &[9, 8, 7],
            created_at: Some(10),
        })
        .unwrap();
    let category_id = store.add_category("Favorites").unwrap();
    store
        .assign_image_to_category("image-1", &category_id)
        .unwrap();
    path.to_string_lossy().to_string()
}

#[test]
fn loads_images_captions_tags_and_categories() {
    let dir = tempdir().unwrap();
    let vault = NativeVaultStore::open_vault(seeded_vault_path(&dir), None).unwrap();

    let categories = vault.load_categories().unwrap();
    assert_eq!(categories[0].image_count, Some(1));
    let category_id = categories[0].id.clone();

    let page = vault.load_thumbnail_page(1, 0, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].thumbnail.as_ref(), &[9, 8, 7]);
    assert_eq!(page.items[0].captions.len(), 3);
    assert_eq!(page.items[0].categories[0].title, "Favorites");

    let category_page = vault.load_thumbnail_page(10, 0, Some(category_id)).unwrap();
    assert_eq!(category_page.items.len(), 1);

    let full = vault.load_full_image("image-1".to_string()).unwrap();
    assert_eq!(full.mime_type, "image/png");
    assert_eq!(full.data.as_ref(), &[1, 2, 3, 4]);

    let captions = vault.load_image_captions("image-1".to_string()).unwrap();
    assert!(captions.iter().any(|caption| caption.text == "cat"));
    let tags = vault.load_tag_summaries().unwrap();
    let cat_tag = tags.iter().find(|tag| tag.text == "cat").unwrap();
    assert_eq!(cat_tag.image_count, 1);
    assert_eq!(cat_tag.image_ids, vec!["image-1".to_string()]);
}

#[test]
fn server_info_carries_the_owner_token_only_while_running() {
    let dir = tempdir().unwrap();
    let vault = NativeVaultStore::open_vault(seeded_vault_path(&dir), None).unwrap();
    assert_eq!(vault.server_status().unwrap().owner_token, None);

    let started = vault
        .start_server(NativeServerConfig {
            port: None,
            password: None,
            default_access: None,
            item_rules: None,
            lan_enabled: None,
            vault_file_name: None,
        })
        .unwrap();
    let token = started
        .owner_token
        .clone()
        .expect("running servers expose it");
    assert!(!token.is_empty());
    assert_eq!(
        vault.server_status().unwrap().owner_token,
        Some(token.clone())
    );
    assert_eq!(
        vault
            .update_server_access("none".to_string(), None)
            .unwrap()
            .owner_token,
        Some(token)
    );

    assert!(vault.stop_server().unwrap());
    assert_eq!(vault.server_status().unwrap().owner_token, None);
    vault.close().unwrap();
}

#[test]
fn missing_file_maps_to_stable_code() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("missing.naivl");
    let error = match NativeVaultStore::open_vault(path.to_string_lossy().to_string(), None) {
        Ok(_) => panic!("missing file unexpectedly opened vault"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("missing_file:"));
    assert!(!std::fs::exists(path).unwrap());
}
