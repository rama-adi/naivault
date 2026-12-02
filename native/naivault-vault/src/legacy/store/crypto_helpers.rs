use super::*;
use rand::RngCore;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};

/// AES-256-GCM under the vault key with the key schedule expanded once.
///
/// Uses ring because it picks hardware AES/GHASH on every target at runtime;
/// the RustCrypto `aes-gcm` backend only uses ARMv8 crypto instructions behind
/// compile-time cfg flags, which made Apple Silicon decrypt at ~200 MB/s. The
/// payload layout matches `crate::legacy::crypto`: nonce (12) || ciphertext || tag (16).
#[derive(Clone)]
pub(super) struct VaultCipher(LessSafeKey);

impl VaultCipher {
    pub(super) fn new(vault_key: &[u8; VAULT_KEY_LEN]) -> Result<Self, StoreError> {
        let key = UnboundKey::new(&AES_256_GCM, vault_key).map_err(|_| StoreError::Crypto)?;
        Ok(Self(LessSafeKey::new(key)))
    }

    pub(super) fn encrypt(&self, plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        let mut nonce = [0_u8; NONCE_LEN];
        rand::thread_rng().fill_bytes(&mut nonce);
        let mut out = Vec::with_capacity(NONCE_LEN + plain.len() + AES_256_GCM.tag_len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(plain);
        let tag = self
            .0
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut out[NONCE_LEN..],
            )
            .map_err(|_| StoreError::Crypto)?;
        out.extend_from_slice(tag.as_ref());
        Ok(out)
    }

    /// Decrypts in place, reusing the payload buffer read from SQLite.
    pub(super) fn decrypt_owned(&self, mut payload: Vec<u8>) -> Result<Vec<u8>, StoreError> {
        let nonce = payload
            .get(..NONCE_LEN)
            .and_then(|raw| Nonce::try_assume_unique_for_key(raw).ok())
            .ok_or(StoreError::Crypto)?;
        let plain_len = self
            .0
            .open_within(nonce, Aad::empty(), &mut payload, NONCE_LEN..)
            .map_err(|_| StoreError::Crypto)?
            .len();
        payload.truncate(plain_len);
        Ok(payload)
    }

    pub(super) fn decrypt(&self, payload: &[u8]) -> Result<Vec<u8>, StoreError> {
        self.decrypt_owned(payload.to_vec())
    }
}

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
        self.cipher.encrypt(plain)
    }

    pub(super) fn decrypt_bytes(&self, cipher: &[u8]) -> Result<Vec<u8>, StoreError> {
        self.cipher.decrypt(cipher)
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
