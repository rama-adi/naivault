use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngCore;

use crate::error::StoreError;
use crate::store::KdfParams;

pub const VAULT_KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
pub(crate) const SALT_LEN: usize = 16;

pub fn new_vault_key() -> [u8; VAULT_KEY_LEN] {
    let mut vault_key = [0_u8; VAULT_KEY_LEN];
    rand::thread_rng().fill_bytes(&mut vault_key);
    vault_key
}

pub fn new_salt() -> [u8; SALT_LEN] {
    let mut salt = [0_u8; SALT_LEN];
    rand::thread_rng().fill_bytes(&mut salt);
    salt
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
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0_u8; VAULT_KEY_LEN];
    argon2
        .hash_password_into(password.as_bytes(), &salt, &mut out)
        .map_err(|_| StoreError::Crypto)?;
    Ok(out)
}

pub fn encrypt_with_key(key: &[u8; VAULT_KEY_LEN], plain: &[u8]) -> Result<Vec<u8>, StoreError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| StoreError::Crypto)?;
    let mut nonce_bytes = [0_u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plain)
        .map_err(|_| StoreError::Crypto)?;

    let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub fn decrypt_with_key(key: &[u8; VAULT_KEY_LEN], payload: &[u8]) -> Result<Vec<u8>, StoreError> {
    if payload.len() < NONCE_LEN {
        return Err(StoreError::Crypto);
    }
    let (nonce_raw, ciphertext) = payload.split_at(NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_raw);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| StoreError::Crypto)?;
    cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| StoreError::Crypto)
}
