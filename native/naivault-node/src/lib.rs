#![forbid(unsafe_op_in_unsafe_fn)]

use std::path::Path;
use std::sync::Mutex;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::imageops;
use image::{GenericImageView, ImageEncoder};
use napi::bindgen_prelude::Buffer;
use napi::{Error, Result, Status};
use napi_derive::napi;
use rusqlite::Connection;

mod crypto;
mod error;
mod metadata;
mod schema;
mod store;

use error::StoreError;
use metadata::ImageInput;
use store::{CategoryRecord, LockMode, MigrationBatch, VaultStore};

#[napi]
pub fn generate_thumbnail_payload(
    image: Buffer,
    width: u32,
    height: u32,
    max_edge: u32,
    max_bytes: u32,
) -> Result<Buffer> {
    if width == 0 || height == 0 || max_edge == 0 || max_bytes == 0 {
        return Err(code_error("invalid_import", "invalid thumbnail dimensions"));
    }

    let decoded = image::load_from_memory_with_format(image.as_ref(), image::ImageFormat::Png)
        .map_err(|error| code_error("invalid_import", format!("decode png failed: {error}")))?;
    let thumbnail = resize_to_fit(decoded, max_edge);
    let encoded = encode_png(thumbnail, CompressionType::Default)?;
    if encoded.len() <= max_bytes as usize {
        return Ok(Buffer::from(encoded));
    }

    let decoded_thumb = image::load_from_memory_with_format(&encoded, image::ImageFormat::Png)
        .map_err(|error| {
            code_error(
                "invalid_import",
                format!("decode compacted thumbnail failed: {error}"),
            )
        })?;
    let compacted = resize_to_fit(decoded_thumb, 256);
    Ok(Buffer::from(encode_png(compacted, CompressionType::Best)?))
}

#[napi]
pub struct NativeVaultStore {
    inner: Mutex<Option<VaultStore>>,
}

#[napi]
impl NativeVaultStore {
    #[napi(factory)]
    pub fn create_vault(
        vault_path: String,
        lock_mode: String,
        password: Option<String>,
    ) -> Result<Self> {
        let mode = parse_lock_mode(&lock_mode)?;
        let conn = Connection::open(vault_path).map_err(map_db_open_error)?;
        configure_connection(&conn).map_err(map_db_open_error)?;
        let store = VaultStore::create(conn, mode, password.as_deref()).map_err(map_store_error)?;
        Ok(Self {
            inner: Mutex::new(Some(store)),
        })
    }

    #[napi(factory)]
    pub fn open_vault(vault_path: String, password: Option<String>) -> Result<Self> {
        if !Path::new(&vault_path).exists() {
            return Err(code_error("missing_file", "vault file does not exist"));
        }
        let conn = Connection::open(vault_path).map_err(map_db_open_error)?;
        configure_connection(&conn).map_err(map_db_open_error)?;
        let store = VaultStore::unlock(conn, password.as_deref()).map_err(map_store_error)?;
        Ok(Self {
            inner: Mutex::new(Some(store)),
        })
    }

    #[napi]
    pub fn close(&self) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| code_error("native_failure", "vault mutex poisoned"))?;
        *guard = None;
        Ok(())
    }

    #[napi]
    pub fn schema_version(&self) -> Result<u32> {
        self.with_store(|store| store.schema_version())
    }

    #[napi]
    pub fn needs_schema_migration(&self) -> Result<bool> {
        self.with_store(|store| store.needs_schema_migration())
    }

    #[napi]
    pub fn backcompat_target(&self) -> Result<Option<u32>> {
        self.with_store(|store| store.backcompat_target())
    }

    #[napi]
    pub fn migrate_to_v2(&self, backcompat_target: Option<u32>) -> Result<u32> {
        self.with_store(|store| store.migrate_to_v2(backcompat_target))
    }

    #[napi(js_name = "migrateToV2Batch")]
    pub fn migrate_to_v2_batch(
        &self,
        backcompat_target: Option<u32>,
        limit: u32,
    ) -> Result<NativeMigrationBatch> {
        let batch =
            self.with_store(|store| store.migrate_to_v2_batch(backcompat_target, limit as usize))?;
        Ok(batch.into())
    }

    #[napi]
    pub fn load_thumbnail_page(
        &self,
        limit: u32,
        offset: u32,
        category_id: Option<String>,
    ) -> Result<NativeThumbnailPage> {
        let page = self.with_store(|store| match category_id {
            Some(category_id) => {
                store.load_thumbnails_by_category_id(&category_id, limit as usize, offset as usize)
            }
            None => store.load_thumbnails(limit as usize, offset as usize),
        })?;

        let mut items = Vec::with_capacity(page.items.len());
        for item in page.items {
            items.push(NativeThumbnail {
                id: item.id,
                thumbnail: Buffer::from(item.thumbnail),
                created_at: item.created_at,
                captions: item
                    .captions
                    .into_iter()
                    .map(|caption| NativeCaption {
                        id: caption.id,
                        image_id: String::new(),
                        text: caption.text,
                        caption_type: caption.caption_type,
                    })
                    .collect(),
                categories: item.categories.into_iter().map(native_category).collect(),
            });
        }

        Ok(NativeThumbnailPage {
            items,
            total: page.total as u32,
            next_offset: page.next_offset.map(|value| value as u32),
        })
    }

    #[napi]
    pub fn load_thumbnail_summary_page(
        &self,
        limit: u32,
        offset: u32,
        category_id: Option<String>,
    ) -> Result<NativeThumbnailSummaryPage> {
        let page = self.with_store(|store| {
            store.load_thumbnail_summary(limit as usize, offset as usize, category_id.as_deref())
        })?;

        let mut items = Vec::with_capacity(page.items.len());
        for item in page.items {
            items.push(NativeThumbnailSummary {
                id: item.id,
                created_at: item.created_at,
                primary_caption: item.primary_caption,
                search_text: item.search_text,
                categories: item.categories.into_iter().map(native_category).collect(),
            });
        }

        Ok(NativeThumbnailSummaryPage {
            items,
            total: page.total as u32,
            next_offset: page.next_offset.map(|value| value as u32),
        })
    }

    #[napi]
    pub fn find_image_ids_by_caption(
        &self,
        caption_type: String,
        normalized_text: String,
    ) -> Result<Vec<String>> {
        self.with_store(|store| store.find_image_ids_by_caption(&caption_type, &normalized_text))
    }

    #[napi]
    pub fn load_image_captions(&self, image_id: String) -> Result<Vec<NativeCaption>> {
        let captions = self.with_store(|store| store.load_image_captions(&image_id))?;
        Ok(captions
            .into_iter()
            .map(|caption| NativeCaption {
                id: caption.id,
                image_id: String::new(),
                text: caption.text,
                caption_type: caption.caption_type,
            })
            .collect())
    }

    #[napi]
    pub fn load_thumbnails_by_ids(
        &self,
        image_ids: Vec<String>,
        limit: u32,
        offset: u32,
    ) -> Result<NativeThumbnailPage> {
        let page = self.with_store(|store| {
            store.load_thumbnails_by_ids(&image_ids, limit as usize, offset as usize)
        })?;

        let mut items = Vec::with_capacity(page.items.len());
        for item in page.items {
            items.push(NativeThumbnail {
                id: item.id,
                thumbnail: Buffer::from(item.thumbnail),
                created_at: item.created_at,
                captions: item
                    .captions
                    .into_iter()
                    .map(|caption| NativeCaption {
                        id: caption.id,
                        image_id: String::new(),
                        text: caption.text,
                        caption_type: caption.caption_type,
                    })
                    .collect(),
                categories: item.categories.into_iter().map(native_category).collect(),
            });
        }

        Ok(NativeThumbnailPage {
            items,
            total: page.total as u32,
            next_offset: page.next_offset.map(|value| value as u32),
        })
    }

    #[napi]
    pub fn load_captions(&self) -> Result<Vec<NativeCaption>> {
        let captions = self.with_store(|store| store.load_captions())?;
        Ok(captions
            .into_iter()
            .map(|caption| NativeCaption {
                id: caption.id,
                image_id: caption.image_id,
                text: caption.text,
                caption_type: caption.caption_type,
            })
            .collect())
    }

    #[napi]
    pub fn load_tag_summaries(&self) -> Result<Vec<NativeTagSummary>> {
        let tags = self.with_store(|store| store.load_tag_summaries())?;
        Ok(tags
            .into_iter()
            .map(|tag| NativeTagSummary {
                text: tag.text,
                caption_type: tag.caption_type,
                image_count: tag.image_count,
                image_ids: tag.image_ids,
            })
            .collect())
    }

    #[napi]
    pub fn load_categories(&self) -> Result<Vec<NativeCategory>> {
        let categories = self.with_store(|store| store.load_categories())?;
        Ok(categories.into_iter().map(native_category).collect())
    }

    #[napi]
    pub fn load_full_image(&self, image_id: String) -> Result<NativeFullImage> {
        let (mime_type, data, _created_at) =
            self.with_store(|store| store.load_full_image_bytes(&image_id))?;
        Ok(NativeFullImage {
            image_id,
            mime_type,
            data: Buffer::from(data),
        })
    }

    #[napi]
    pub fn load_image_metadata(&self, image_id: String) -> Result<Option<String>> {
        self.with_store(|store| store.load_image_metadata_json(&image_id))
    }

    #[napi]
    pub fn insert_image(
        &self,
        image_id: Option<String>,
        metadata_comment_json: String,
        image_type: String,
        image: Buffer,
        thumbnail: Buffer,
        created_at: Option<i64>,
    ) -> Result<String> {
        self.with_store(|store| {
            store.insert_image(ImageInput {
                id: image_id.as_deref(),
                metadata_comment_json: &metadata_comment_json,
                image_type: &image_type,
                image_bytes: image.as_ref(),
                thumbnail_bytes: thumbnail.as_ref(),
                created_at,
            })
        })
    }

    #[napi]
    pub fn update_thumbnail(&self, image_id: String, thumbnail: Buffer) -> Result<bool> {
        self.with_store(|store| store.update_thumbnail(&image_id, thumbnail.as_ref()))
    }

    #[napi]
    pub fn delete_image(&self, image_id: String) -> Result<bool> {
        self.with_store(|store| store.delete_image(&image_id))
    }

    #[napi]
    pub fn add_category(&self, title: String) -> Result<String> {
        self.with_store(|store| store.add_category(&title))
    }

    #[napi]
    pub fn delete_category(&self, category_id: String) -> Result<bool> {
        self.with_store(|store| store.delete_category(&category_id))
    }

    #[napi]
    pub fn assign_category(&self, image_id: String, category_id: String) -> Result<bool> {
        self.with_store(|store| store.assign_image_to_category(&image_id, &category_id))?;
        Ok(true)
    }
}

impl NativeVaultStore {
    fn with_store<T>(
        &self,
        action: impl FnOnce(&VaultStore) -> std::result::Result<T, StoreError>,
    ) -> Result<T> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| code_error("native_failure", "vault mutex poisoned"))?;
        let store = guard
            .as_ref()
            .ok_or_else(|| code_error("closed_session", "vault session is closed"))?;
        action(store).map_err(map_store_error)
    }
}

#[napi(object)]
pub struct NativeCaption {
    pub id: String,
    pub image_id: String,
    pub text: String,
    pub caption_type: String,
}

#[napi(object)]
pub struct NativeCategory {
    pub id: String,
    pub title: String,
    pub image_count: Option<u32>,
}

#[napi(object)]
pub struct NativeTagSummary {
    pub text: String,
    pub caption_type: String,
    pub image_count: u32,
    pub image_ids: Vec<String>,
}

#[napi(object)]
pub struct NativeThumbnail {
    pub id: String,
    pub thumbnail: Buffer,
    pub created_at: i64,
    pub captions: Vec<NativeCaption>,
    pub categories: Vec<NativeCategory>,
}

#[napi(object)]
pub struct NativeThumbnailPage {
    pub items: Vec<NativeThumbnail>,
    pub total: u32,
    pub next_offset: Option<u32>,
}

#[napi(object)]
pub struct NativeThumbnailSummary {
    pub id: String,
    pub created_at: i64,
    pub primary_caption: Option<String>,
    pub search_text: String,
    pub categories: Vec<NativeCategory>,
}

#[napi(object)]
pub struct NativeThumbnailSummaryPage {
    pub items: Vec<NativeThumbnailSummary>,
    pub total: u32,
    pub next_offset: Option<u32>,
}

#[napi(object)]
pub struct NativeMigrationBatch {
    pub schema_version: u32,
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
}

impl From<MigrationBatch> for NativeMigrationBatch {
    fn from(batch: MigrationBatch) -> Self {
        Self {
            schema_version: batch.schema_version,
            processed: batch.processed,
            remaining: batch.remaining,
            total: batch.total,
            finalized: batch.finalized,
        }
    }
}

#[napi(object)]
pub struct NativeFullImage {
    pub image_id: String,
    pub mime_type: String,
    pub data: Buffer,
}

fn configure_connection(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "cache_size", -65536)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "mmap_size", 268_435_456_i64)?;
    Ok(())
}

fn resize_to_fit(image: image::DynamicImage, max_edge: u32) -> image::DynamicImage {
    let (width, height) = image.dimensions();
    if width <= max_edge && height <= max_edge {
        return image;
    }

    let ratio = max_edge as f32 / width.max(height) as f32;
    let target_width = ((width as f32 * ratio).round() as u32).max(1);
    let target_height = ((height as f32 * ratio).round() as u32).max(1);
    image.resize_exact(target_width, target_height, imageops::FilterType::Lanczos3)
}

fn encode_png(image: image::DynamicImage, compression: CompressionType) -> Result<Vec<u8>> {
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut output = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut output, compression, FilterType::NoFilter);
    encoder
        .write_image(rgba.as_raw(), width, height, image::ColorType::Rgba8.into())
        .map_err(|error| code_error("invalid_import", format!("encode png failed: {error}")))?;
    Ok(output)
}

fn native_category(category: CategoryRecord) -> NativeCategory {
    NativeCategory {
        id: category.id,
        title: category.title,
        image_count: category.image_count,
    }
}

fn parse_lock_mode(value: &str) -> Result<LockMode> {
    match value {
        "open" => Ok(LockMode::Open),
        "password" => Ok(LockMode::MasterPassword),
        _ => Err(code_error("invalid_vault", "invalid lock mode")),
    }
}

fn map_db_open_error(error: rusqlite::Error) -> Error {
    code_error("invalid_vault", format!("open db failed: {error}"))
}

fn map_store_error(error: StoreError) -> Error {
    match error {
        StoreError::MissingPassword => {
            code_error("missing_password", "master password is required")
        }
        StoreError::UnexpectedPassword | StoreError::PasswordNotExpected => {
            code_error("unexpected_password", "password was not expected")
        }
        StoreError::Crypto => code_error("wrong_password", "password was incorrect"),
        StoreError::InvalidMetadata(message) => code_error("invalid_vault", message),
        StoreError::Db(error) => code_error("native_failure", error.to_string()),
        StoreError::Serde(error) => code_error("native_failure", error.to_string()),
    }
}

fn code_error(code: &str, message: impl Into<String>) -> Error {
    Error::new(
        Status::GenericFailure,
        format!("{code}: {}", message.into()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
