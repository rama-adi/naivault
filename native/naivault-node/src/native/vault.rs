use super::*;

#[napi]
pub struct NativeVaultStore {
    inner: Arc<Mutex<Option<VaultStore>>>,
    server: Mutex<Option<server::ServerHandle>>,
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
            inner: Arc::new(Mutex::new(Some(store))),
            server: Mutex::new(None),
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
            inner: Arc::new(Mutex::new(Some(store))),
            server: Mutex::new(None),
        })
    }

    #[napi]
    pub fn close(&self) -> Result<()> {
        self.stop_server()?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| code_error("native_failure", "vault mutex poisoned"))?;
        *guard = None;
        Ok(())
    }

    #[napi(js_name = "startServer")]
    pub fn start_server(&self, config: NativeServerConfig) -> Result<NativeServerInfo> {
        let mut server = self
            .server
            .lock()
            .map_err(|_| code_error("native_failure", "server mutex poisoned"))?;
        if let Some(existing) = server.as_ref() {
            return Ok(NativeServerInfo {
                running: true,
                port: existing.info.port,
                local_address: existing.info.local_address.clone(),
                network_addresses: existing.info.network_addresses.clone(),
                lan_enabled: existing.info.lan_enabled,
                auth_required: existing.info.auth_required,
            });
        }
        // Fail before binding if this N-API object was already closed.
        if self
            .inner
            .lock()
            .map_err(|_| code_error("native_failure", "vault mutex poisoned"))?
            .is_none()
        {
            return Err(code_error("closed_session", "vault session is closed"));
        }
        let handle = server::start(self.inner.clone(), config).map_err(map_store_error)?;
        let info = NativeServerInfo {
            running: true,
            port: handle.info.port,
            local_address: handle.info.local_address.clone(),
            network_addresses: handle.info.network_addresses.clone(),
            lan_enabled: handle.info.lan_enabled,
            auth_required: handle.info.auth_required,
        };
        *server = Some(handle);
        Ok(info)
    }

    #[napi(js_name = "stopServer")]
    pub fn stop_server(&self) -> Result<bool> {
        let handle = self
            .server
            .lock()
            .map_err(|_| code_error("native_failure", "server mutex poisoned"))?
            .take();
        if let Some(handle) = handle {
            handle.stop();
            return Ok(true);
        }
        Ok(false)
    }

    #[napi(js_name = "serverStatus")]
    pub fn server_status(&self) -> Result<NativeServerInfo> {
        let server = self
            .server
            .lock()
            .map_err(|_| code_error("native_failure", "server mutex poisoned"))?;
        Ok(match server.as_ref() {
            Some(handle) => NativeServerInfo {
                running: true,
                port: handle.info.port,
                local_address: handle.info.local_address.clone(),
                network_addresses: handle.info.network_addresses.clone(),
                lan_enabled: handle.info.lan_enabled,
                auth_required: handle.info.auth_required,
            },
            None => NativeServerInfo {
                running: false,
                port: None,
                local_address: None,
                network_addresses: Vec::new(),
                lan_enabled: false,
                auth_required: false,
            },
        })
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

    #[napi(js_name = "rebuildTagIndexBatch")]
    pub fn rebuild_tag_index_batch(&self, limit: u32) -> Result<NativeTagRebuildBatch> {
        let batch = self.with_store(|store| store.rebuild_tags_batch(limit as usize))?;
        Ok(batch.into())
    }

    #[napi(js_name = "cancelTagIndexRebuild")]
    pub fn cancel_tag_index_rebuild(&self) -> Result<bool> {
        self.with_store(|store| store.cancel_tag_rebuild())
    }

    #[napi(js_name = "compressionConfig")]
    pub fn compression_config(&self) -> Result<NativeCompressionConfig> {
        self.with_store(|store| store.compression_config())
            .map(Into::into)
    }

    #[napi(js_name = "compressVaultBatch")]
    pub fn compress_vault_batch(
        &self,
        algorithm: String,
        original_vault_size: Option<i64>,
        max_rows: u32,
        queue_byte_budget: u32,
    ) -> Result<NativeCompressionBatch> {
        self.with_store(|store| {
            store.compress_vault_batch(
                &algorithm,
                original_vault_size,
                max_rows as usize,
                queue_byte_budget as usize,
            )
        })
        .map(Into::into)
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

    #[napi(js_name = "loadFilteredThumbnailSummaryPage")]
    pub fn load_filtered_thumbnail_summary_page(
        &self,
        filter: NativeThumbnailFilter,
        limit: u32,
        offset: u32,
        category_id: Option<String>,
    ) -> Result<NativeThumbnailSummaryPage> {
        let filter = parse_thumbnail_filter(filter)?;
        let page = self.with_store(|store| {
            store.load_filtered_thumbnail_summary(
                &filter,
                limit as usize,
                offset as usize,
                category_id.as_deref(),
            )
        })?;
        Ok(native_thumbnail_summary_page(page))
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

fn native_thumbnail_summary_page(page: ThumbnailSummaryPage) -> NativeThumbnailSummaryPage {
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
    NativeThumbnailSummaryPage {
        items,
        total: page.total as u32,
        next_offset: page.next_offset.map(|value| value as u32),
    }
}

fn parse_thumbnail_filter(filter: NativeThumbnailFilter) -> Result<ThumbnailSummaryFilter> {
    let sort = match filter.sort.as_deref().unwrap_or("newest") {
        "newest" => ThumbnailSummarySort::Newest,
        "oldest" => ThumbnailSummarySort::Oldest,
        _ => {
            return Err(code_error(
                "invalid_vault",
                "native filtered summary supports only newest or oldest sort",
            ));
        }
    };
    let category_mode = match filter.category_mode.as_deref().unwrap_or("any") {
        "any" => ThumbnailSummaryCategoryMode::Any,
        "categorized" => ThumbnailSummaryCategoryMode::Categorized,
        "uncategorized" => ThumbnailSummaryCategoryMode::Uncategorized,
        "selected_any" => ThumbnailSummaryCategoryMode::SelectedAny,
        "selected_all" => ThumbnailSummaryCategoryMode::SelectedAll,
        _ => return Err(code_error("invalid_vault", "unknown category filter mode")),
    };
    if filter.caption_type.is_some() != filter.caption_text.is_some() {
        return Err(code_error(
            "invalid_vault",
            "caption type and text must be provided together",
        ));
    }
    Ok(ThumbnailSummaryFilter {
        min_created_at: filter.min_created_at,
        sort,
        category_mode,
        category_ids: filter.category_ids.unwrap_or_default(),
        caption_type: filter.caption_type,
        caption_text: filter.caption_text.map(|text| text.trim().to_lowercase()),
    })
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
