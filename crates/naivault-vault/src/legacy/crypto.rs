//! The `.naivl` key schedule and row cipher: Argon2id key-encryption key,
//! AES-256-GCM rows laid out `nonce (12) || ciphertext || tag (16)`.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngCore;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce as RingNonce, UnboundKey};

use crate::error::StoreError;

pub const VAULT_KEY_LEN: usize = 32;
pub const SALT_LEN: usize = 16;

#[derive(Debug, Clone, Copy)]
pub struct KdfParams {
    pub memory_cost_kib: u32,
    pub time_cost: u32,
    pub parallelism: u32,
}

pub fn derive_kek(
    password: &str,
    salt: [u8; SALT_LEN],
    kdf: KdfParams,
) -> Result<[u8; VAULT_KEY_LEN], StoreError> {
    let params = Params::new(
        kdf.memory_cost_kib,
        kdf.time_cost,
        kdf.parallelism,
        Some(VAULT_KEY_LEN),
    )
    .map_err(|_| StoreError::Crypto)?;
    let mut out = [0_u8; VAULT_KEY_LEN];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &salt, &mut out)
        .map_err(|_| StoreError::Crypto)?;
    Ok(out)
}

/// Opens the wrapped vault key; a wrong password fails here.
pub fn decrypt_with_key(key: &[u8; VAULT_KEY_LEN], payload: &[u8]) -> Result<Vec<u8>, StoreError> {
    if payload.len() < 12 {
        return Err(StoreError::Crypto);
    }
    let (nonce, ciphertext) = payload.split_at(12);
    Aes256Gcm::new_from_slice(key)
        .map_err(|_| StoreError::Crypto)?
        .decrypt(Nonce::from_slice(nonce), ciphertext)
        .map_err(|_| StoreError::WrongPassword)
}

/// AES-256-GCM under the vault key (ring, for hardware AES everywhere).
pub struct VaultCipher(LessSafeKey);

impl VaultCipher {
    pub fn new(vault_key: &[u8; VAULT_KEY_LEN]) -> Result<Self, StoreError> {
        let key = UnboundKey::new(&AES_256_GCM, vault_key).map_err(|_| StoreError::Crypto)?;
        Ok(Self(LessSafeKey::new(key)))
    }

    pub fn encrypt(&self, plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        let mut nonce = [0_u8; NONCE_LEN];
        rand::thread_rng().fill_bytes(&mut nonce);
        let mut out = Vec::with_capacity(NONCE_LEN + plain.len() + AES_256_GCM.tag_len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(plain);
        let tag = self
            .0
            .seal_in_place_separate_tag(
                RingNonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut out[NONCE_LEN..],
            )
            .map_err(|_| StoreError::Crypto)?;
        out.extend_from_slice(tag.as_ref());
        Ok(out)
    }

    /// Decrypts in place, reusing the buffer read from SQLite.
    pub fn decrypt_owned(&self, mut payload: Vec<u8>) -> Result<Vec<u8>, StoreError> {
        let nonce = payload
            .get(..NONCE_LEN)
            .and_then(|raw| RingNonce::try_assume_unique_for_key(raw).ok())
            .ok_or(StoreError::Crypto)?;
        let len = self
            .0
            .open_within(nonce, Aad::empty(), &mut payload, NONCE_LEN..)
            .map_err(|_| StoreError::Crypto)?
            .len();
        payload.truncate(len);
        Ok(payload)
    }

    pub fn decrypt(&self, payload: &[u8]) -> Result<Vec<u8>, StoreError> {
        self.decrypt_owned(payload.to_vec())
    }
}
