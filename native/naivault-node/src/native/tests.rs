use super::*;
use napi::bindgen_prelude::Buffer;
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
    let error = match reopened.load_captions() {
        Ok(_) => panic!("closed vault unexpectedly loaded captions"),
        Err(error) => error,
    };
    assert!(error.reason.starts_with("closed_session:"));
}

#[test]
fn insert_load_delete_image_and_categories() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("vault.naivl");
    let vault = NativeVaultStore::create_vault(
        path.to_string_lossy().to_string(),
        "open".to_string(),
        None,
    )
    .unwrap();

    let image_id = vault
        .insert_image(
            Some("image-1".to_string()),
            metadata(),
            "image/png".to_string(),
            Buffer::from(vec![1, 2, 3, 4]),
            Buffer::from(vec![9, 8, 7]),
            Some(10),
        )
        .unwrap();
    assert_eq!(image_id, "image-1");

    let category_id = vault.add_category("Favorites".to_string()).unwrap();
    assert!(
        vault
            .assign_category(image_id.clone(), category_id.clone())
            .unwrap()
    );
    let categories = vault.load_categories().unwrap();
    assert_eq!(categories[0].image_count, Some(1));

    let page = vault.load_thumbnail_page(1, 0, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].thumbnail.as_ref(), &[9, 8, 7]);
    assert_eq!(page.items[0].captions.len(), 3);
    assert_eq!(page.items[0].categories[0].title, "Favorites");

    let category_page = vault
        .load_thumbnail_page(10, 0, Some(category_id.clone()))
        .unwrap();
    assert_eq!(category_page.items.len(), 1);

    let full = vault.load_full_image(image_id.clone()).unwrap();
    assert_eq!(full.mime_type, "image/png");
    assert_eq!(full.data.as_ref(), &[1, 2, 3, 4]);

    let captions = vault.load_captions().unwrap();
    assert!(captions.iter().any(|caption| caption.text == "cat"));
    let tags = vault.load_tag_summaries().unwrap();
    let cat_tag = tags.iter().find(|tag| tag.text == "cat").unwrap();
    assert_eq!(cat_tag.image_count, 1);
    assert_eq!(cat_tag.image_ids, vec!["image-1".to_string()]);

    assert!(vault.delete_category(category_id).unwrap());
    assert!(vault.load_categories().unwrap().is_empty());
    assert!(vault.delete_image(image_id).unwrap());
    assert_eq!(vault.load_thumbnail_page(10, 0, None).unwrap().total, 0);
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
