//! A `.naivl` vault opened for its upgrade: unlock, the vault id and the
//! decryption of its rows. Nothing here serves the app any more.

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::legacy::crypto::{
    KdfParams, SALT_LEN, VAULT_KEY_LEN, VaultCipher, decrypt_with_key, derive_kek,
};
use crate::legacy::schema::{get_meta, initialize_schema, read_fixed_meta, read_u32_meta};
use crate::records::LockMode;

pub struct VaultStore {
    pub(crate) conn: Connection,
    pub(crate) vault_key: [u8; VAULT_KEY_LEN],
    pub(crate) cipher: VaultCipher,
}

impl VaultStore {
    /// Unlocks a `.naivl`. The connection leaves WAL mode first, so the
    /// migration's writes land in the main file (older builds switch a
    /// local vault back to WAL when they open it).
    pub fn unlock(conn: Connection, master_password: Option<&str>) -> Result<Self, StoreError> {
        // Read-only files keep their mode; nothing is written to them.
        let _ = conn.pragma_update(None, "journal_mode", "DELETE");
        initialize_schema(&conn)?;
        let vault_key = read_vault_key(&conn, master_password)?;
        conn.set_prepared_statement_cache_capacity(64);
        Ok(Self {
            cipher: VaultCipher::new(&vault_key)?,
            conn,
            vault_key,
        })
    }

    /// How this vault unlocks: open, or with its master password.
    pub fn lock_mode(&self) -> Result<LockMode, StoreError> {
        read_lock_mode(&self.conn)
    }

    /// The vault id clients key their credentials by. Derived from the
    /// vault key exactly as the `.nvlhd` vault does, so it carries over.
    pub fn vault_id(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"naivault vault id v1\0");
        hasher.update(self.vault_key);
        let digest = hasher.finalize();
        base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            &digest[..16],
        )
    }

    pub fn pairing_required(&self) -> Result<bool, StoreError> {
        Ok(get_meta(&self.conn, "pairing_required")?.as_deref() == Some(b"1"))
    }

    pub(crate) fn decrypt_bytes(&self, payload: &[u8]) -> Result<Vec<u8>, StoreError> {
        self.cipher.decrypt(payload)
    }

    pub(crate) fn decrypt_string(&self, payload: &[u8]) -> Result<String, StoreError> {
        String::from_utf8(self.decrypt_bytes(payload)?)
            .map_err(|_| StoreError::InvalidMetadata("utf8 decode"))
    }

    pub(crate) fn encrypt_bytes(&self, plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        self.cipher.encrypt(plain)
    }
}

fn read_lock_mode(conn: &Connection) -> Result<LockMode, StoreError> {
    let raw =
        get_meta(conn, "lock_mode")?.ok_or(StoreError::InvalidMetadata("lock_mode missing"))?;
    LockMode::parse(
        std::str::from_utf8(&raw).map_err(|_| StoreError::InvalidMetadata("lock_mode utf8"))?,
    )
}

fn read_vault_key(
    conn: &Connection,
    master_password: Option<&str>,
) -> Result<[u8; VAULT_KEY_LEN], StoreError> {
    Ok(match read_lock_mode(conn)? {
        LockMode::Open => {
            if master_password.is_some() {
                return Err(StoreError::PasswordNotExpected);
            }
            read_fixed_meta::<VAULT_KEY_LEN>(conn, "vault_key_plain")?
        }
        LockMode::MasterPassword => {
            let password = master_password.ok_or(StoreError::MissingPassword)?;
            let wrapped = get_meta(conn, "vault_key_wrapped")?
                .ok_or(StoreError::InvalidMetadata("vault_key_wrapped missing"))?;
            let kek = derive_kek(
                password,
                read_fixed_meta::<{ SALT_LEN }>(conn, "kdf_salt")?,
                read_kdf(conn)?,
            )?;
            decrypt_with_key(&kek, &wrapped)?
                .try_into()
                .map_err(|_| StoreError::InvalidMetadata("vault_key length"))?
        }
    })
}

pub(crate) fn read_kdf(conn: &Connection) -> Result<KdfParams, StoreError> {
    Ok(KdfParams {
        memory_cost_kib: read_u32_meta(conn, "kdf_memory_cost_kib")?,
        time_cost: read_u32_meta(conn, "kdf_time_cost")?,
        parallelism: read_u32_meta(conn, "kdf_parallelism")?,
    })
}
