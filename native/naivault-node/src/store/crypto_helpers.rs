use super::*;

impl VaultStore {
    pub(super) fn caption_lookup_hash(&self, normalized: &str, caption_type: &str) -> Vec<u8> {
        let mut hasher = Sha256::new();
        hasher.update(self.vault_key);
        hasher.update(b"naivault-caption-v2\0");
        hasher.update(caption_type.as_bytes());
        hasher.update(b"\0");
        hasher.update(normalized.as_bytes());
        hasher.finalize().to_vec()
    }

    pub(super) fn legacy_caption_lookup_hash(&self, normalized: &str) -> Vec<u8> {
        let mut hasher = Sha256::new();
        hasher.update(self.vault_key);
        hasher.update(normalized.as_bytes());
        hasher.finalize().to_vec()
    }

    pub(super) fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, StoreError> {
        self.encrypt_bytes(value.as_bytes())
    }

    pub(super) fn decrypt_string(&self, value: &[u8]) -> Result<String, StoreError> {
        let bytes = self.decrypt_bytes(value)?;
        String::from_utf8(bytes).map_err(|_| StoreError::InvalidMetadata("utf8 decode"))
    }

    pub(super) fn encrypt_bytes(&self, plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        encrypt_with_key(&self.vault_key, plain)
    }

    pub(super) fn decrypt_bytes(&self, cipher: &[u8]) -> Result<Vec<u8>, StoreError> {
        decrypt_with_key(&self.vault_key, cipher)
    }

    pub(super) fn store_metadata_json(
        &self,
        image_id: &str,
        metadata_json: &str,
    ) -> Result<(), StoreError> {
        let compressed = zstd::encode_all(metadata_json.as_bytes(), METADATA_COMPRESSION_LEVEL)
            .map_err(|_| StoreError::InvalidMetadata("metadata compress"))?;
        let encrypted = self.encrypt_bytes(&compressed)?;
        self.conn.execute(
            "INSERT INTO v2_image_metadata (image_id, metadata_json)
             VALUES (?1, ?2)
             ON CONFLICT(image_id) DO UPDATE SET
                metadata_json = excluded.metadata_json",
            params![image_id, encrypted],
        )?;
        Ok(())
    }
}
