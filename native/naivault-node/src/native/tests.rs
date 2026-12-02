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
    let path = dir.path().join("vault.nvlhd");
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
    assert!(vault.load_tag_summaries().unwrap().is_empty());
    assert_eq!(
        vault.compression_config().unwrap().original_payload_bytes,
        0
    );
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
    assert!(reopened.load_tag_summaries().unwrap().is_empty());
    assert_eq!(
        reopened
            .compression_config()
            .unwrap()
            .original_payload_bytes,
        0
    );
    assert!(!reopened.needs_schema_migration().unwrap());
    reopened.close().unwrap();
}

#[cfg(unix)]
#[test]
fn read_only_vaults_open_for_reading_and_refuse_writes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let path = seeded_vault_path(&dir);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        return; // Running as root: permissions are not enforced.
    }

    let vault = NativeVaultStore::open_vault(path.clone(), None).unwrap();
    assert!(!vault.load_tag_summaries().unwrap().is_empty());
    let error = match vault.set_pairing_required(true) {
        Ok(_) => panic!("wrote to a read-only vault"),
        Err(error) => error,
    };
    assert!(
        error.reason.starts_with("read_only_vault:"),
        "{}",
        error.reason
    );
    vault.close().unwrap();

    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let error = match NativeVaultStore::create_vault(
        locked.join("new.nvlhd").to_string_lossy().to_string(),
        "open".to_string(),
        None,
    ) {
        Ok(_) => panic!("created a vault in a read-only folder"),
        Err(error) => error,
    };
    assert!(
        error.reason.starts_with("read_only_vault:"),
        "{}",
        error.reason
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn legacy_vaults_are_refused_then_upgraded() {
    use naivault_core::vault::legacy::{VaultStore, configure_connection};
    let dir = tempdir().unwrap();
    let legacy = dir.path().join("old.naivl");
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    configure_connection(&conn).unwrap();
    let store = VaultStore::create(conn, core::LockMode::Open, None).unwrap();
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
    drop(store);
    let legacy = legacy.to_string_lossy().to_string();

    let info = inspect_vault_file(legacy.clone()).unwrap();
    assert_eq!(info.format, "naivl");
    assert_eq!(info.password_required, Some(false));
    assert_eq!(info.upgraded_exists, Some(false));
    let target = info.upgraded_path.unwrap();
    assert!(target.ends_with("old.nvlhd"));
    let error = match NativeVaultStore::open_vault(legacy.clone(), None) {
        Ok(_) => panic!("a legacy vault opened"),
        Err(error) => error,
    };
    assert!(
        error.reason.starts_with("legacy_vault:"),
        "{}",
        error.reason
    );

    let upgrader = NativeVaultUpgrader::open(legacy.clone(), None, None).unwrap();
    assert_eq!(upgrader.target_path(), target);
    let mut phases = Vec::new();
    loop {
        let batch = upgrader.step(1).unwrap();
        phases.push(batch.phase.clone());
        if batch.finalized {
            break;
        }
    }
    assert_eq!(phases.last().map(String::as_str), Some("done"));
    upgrader.close().unwrap();
    assert_eq!(
        inspect_vault_file(legacy).unwrap().upgraded_exists,
        Some(true)
    );
    let info = inspect_vault_file(target.clone()).unwrap();
    assert_eq!(info.format, "nvlhd");
    let vault = NativeVaultStore::open_vault(target, None).unwrap();
    assert_eq!(
        vault.load_tag_summaries().unwrap()[0].image_ids,
        ["image-1"]
    );
}

/// Writes go over HTTP now, so the fixture is seeded straight through the
/// core store, as the server's write routes would.
fn seeded_vault_path(dir: &tempfile::TempDir) -> String {
    let path = dir.path().join("vault.nvlhd");
    let store = core::Vault::create(&path, core::LockMode::Open, None).unwrap();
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
fn tag_summaries_cover_the_seeded_image() {
    let dir = tempdir().unwrap();
    let vault = NativeVaultStore::open_vault(seeded_vault_path(&dir), None).unwrap();

    // The tag rebuild worker reads this after rebuilding; vault data itself
    // goes over the hosted HTTP server.
    let tags = vault.load_tag_summaries().unwrap();
    let cat_tag = tags.iter().find(|tag| tag.text == "cat").unwrap();
    assert_eq!(cat_tag.image_count, 1);
    assert_eq!(cat_tag.image_ids, vec!["image-1".to_string()]);
    assert!(vault.compression_config().unwrap().original_payload_bytes > 0);
}

fn server_config() -> NativeServerConfig {
    NativeServerConfig {
        port: None,
        password: None,
        default_access: None,
        item_rules: None,
        lan_enabled: None,
        vault_file_name: None,
        pairing_required: None,
    }
}

#[test]
fn only_the_first_start_hands_out_the_owner_session() {
    let dir = tempdir().unwrap();
    let vault = NativeVaultStore::open_vault(seeded_vault_path(&dir), None).unwrap();
    assert_eq!(vault.server_status().unwrap().owner_session_id, None);

    let started = vault.start_server(server_config()).unwrap();
    assert_eq!(started.auth_mode, "open");
    let session_id = started
        .owner_session_id
        .clone()
        .expect("the first start has it");
    let key = started.owner_key.expect("and its key");
    assert_eq!(key.len(), 32);
    let keys = owner_session_keys(key, session_id).unwrap();
    assert_eq!(keys.c2s.len(), 32);
    assert_ne!(keys.c2s.to_vec(), keys.s2c.to_vec());
    assert!(keys.confirm.is_none());

    // A second holder would reuse the session's nonces.
    let again = vault.start_server(server_config()).unwrap();
    assert!(again.owner_session_id.is_none() && again.owner_key.is_none());
    assert!(vault.server_status().unwrap().owner_session_id.is_none());
    assert!(
        vault
            .update_server_access("none".to_string(), None)
            .unwrap()
            .owner_key
            .is_none()
    );

    assert!(vault.stop_server().unwrap());
    assert!(
        vault
            .start_server(server_config())
            .unwrap()
            .owner_key
            .is_some()
    );
    vault.close().unwrap();
}

#[test]
fn every_vault_of_the_process_shares_one_hub_port() {
    let dir = tempdir().unwrap();
    let first = NativeVaultStore::open_vault(seeded_vault_path(&dir), None).unwrap();
    let other_dir = tempdir().unwrap();
    let second = NativeVaultStore::open_vault(seeded_vault_path(&other_dir), None).unwrap();

    let a = first.start_server(server_config()).unwrap();
    let b = second
        .start_server(NativeServerConfig {
            // Ignored: the hub is already running.
            port: Some(1),
            ..server_config()
        })
        .unwrap();
    assert_eq!(a.port, b.port);
    assert_ne!(a.mount_id, b.mount_id);
    assert!(a.mount_id.is_some() && !a.lan_enabled);

    // Sharing is per vault and in place: same mount, same port.
    let shared = second.set_server_lan(true).unwrap();
    assert!(shared.lan_enabled);
    assert_eq!(shared.mount_id, b.mount_id);
    assert_eq!(shared.port, b.port);
    assert!(!first.server_status().unwrap().lan_enabled);
    assert!(!second.set_server_lan(false).unwrap().lan_enabled);

    // The hub outlives one vault. (Other tests share this process's hub,
    // so whether it stops with the last vault is covered in the core crate.)
    first.close().unwrap();
    assert_eq!(second.server_status().unwrap().port, b.port);
    second.close().unwrap();
    assert!(second.set_server_lan(true).is_err());
}

#[test]
fn pairing_switch_works_with_and_without_a_running_server() {
    let dir = tempdir().unwrap();
    let vault = NativeVaultStore::open_vault(seeded_vault_path(&dir), None).unwrap();
    let status = vault.pairing_status().unwrap();
    assert!(!status.required && status.available && status.code.is_none());
    assert!(vault.set_pairing_required(true).unwrap().required);

    let started = vault.start_server(server_config()).unwrap();
    assert_eq!(started.auth_mode, "pairing", "the stored switch applies");
    let status = vault.pairing_status().unwrap();
    assert_eq!(status.code.as_deref().map(str::len), Some(6));
    assert!(status.expires_in_ms.unwrap() <= 60_000);
    assert!(vault.list_paired_devices().unwrap().is_empty());
    assert!(!vault.remove_paired_device("missing".to_string()).unwrap());

    let status = vault.set_pairing_required(false).unwrap();
    assert!(!status.required && status.code.is_none());
    assert_eq!(vault.server_status().unwrap().auth_mode, "open");
    vault.close().unwrap();
}

#[test]
fn spake2_client_is_single_use_and_reports_a_wrong_secret() {
    use naivault_core::transport::{SessionKeys, Transcript, spake2_server};
    let client = Spake2Client::start(b"secret".to_vec().into(), "instance".to_string());
    let message = client.message().to_vec();
    let (server_message, shared) = spake2_server(b"other", "instance", &message).unwrap();
    let transcript = |server_message: &[u8]| NativeHandshakeTranscript {
        mode: "password".to_string(),
        device_id: None,
        zstd: false,
        instance_id: "instance".to_string(),
        session_id: "session".to_string(),
        server_message: server_message.to_vec().into(),
    };
    let server_keys = SessionKeys::derive(
        &shared,
        Transcript {
            mode: "password",
            device_id: "",
            zstd: false,
            instance_id: "instance",
            session_id: "session",
            client_message: &message,
            server_message: &server_message,
        }
        .hash(),
    );
    let error = match client.finish(
        transcript(&server_message),
        server_keys.server_confirmation().to_vec().into(),
    ) {
        Ok(_) => panic!("a different secret must fail"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("wrong_secret:"));
    let error = match client.finish(transcript(&server_message), vec![0; 32].into()) {
        Ok(_) => panic!("the handshake is single use"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("native_failure:"));
}

#[test]
fn missing_file_maps_to_stable_code() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("missing.nvlhd");
    let error = match NativeVaultStore::open_vault(path.to_string_lossy().to_string(), None) {
        Ok(_) => panic!("missing file unexpectedly opened vault"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("missing_file:"));
    assert!(!std::fs::exists(path).unwrap());
}
