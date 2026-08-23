use super::*;

impl VaultStore {
    pub fn create(
        conn: Connection,
        lock_mode: LockMode,
        master_password: Option<&str>,
    ) -> Result<Self, StoreError> {
        Self::create_with_kdf(conn, lock_mode, master_password, KdfParams::default())
    }

    pub fn create_with_kdf(
        conn: Connection,
        lock_mode: LockMode,
        master_password: Option<&str>,
        kdf: KdfParams,
    ) -> Result<Self, StoreError> {
        match (lock_mode, master_password) {
            (LockMode::Open, Some(_)) => return Err(StoreError::UnexpectedPassword),
            (LockMode::MasterPassword, None) => return Err(StoreError::MissingPassword),
            _ => {}
        }

        initialize_schema(&conn)?;
        let vault_key = new_vault_key();

        write_current_schema_version(&conn)?;
        write_backcompat_target(&conn, None)?;
        set_meta(&conn, "compression_algorithm", b"none")?;
        set_meta(&conn, "lock_mode", lock_mode.as_str().as_bytes())?;
        match lock_mode {
            LockMode::Open => {
                set_meta(&conn, "vault_key_plain", &vault_key)?;
            }
            LockMode::MasterPassword => {
                let password = master_password.ok_or(StoreError::MissingPassword)?;
                let salt = new_salt();
                let kek = derive_kek(password, salt, kdf)?;
                let wrapped = encrypt_with_key(&kek, &vault_key)?;

                set_meta(&conn, "kdf_salt", &salt)?;
                set_meta(
                    &conn,
                    "kdf_memory_cost_kib",
                    &kdf.memory_cost_kib.to_le_bytes(),
                )?;
                set_meta(&conn, "kdf_time_cost", &kdf.time_cost.to_le_bytes())?;
                set_meta(&conn, "kdf_parallelism", &kdf.parallelism.to_le_bytes())?;
                set_meta(&conn, "vault_key_wrapped", &wrapped)?;
            }
        }

        Ok(Self { conn, vault_key })
    }

    pub fn unlock(conn: Connection, master_password: Option<&str>) -> Result<Self, StoreError> {
        initialize_schema(&conn)?;
        let mode_raw = get_meta(&conn, "lock_mode")?
            .ok_or(StoreError::InvalidMetadata("lock_mode missing"))?;
        let mode = LockMode::parse(
            std::str::from_utf8(&mode_raw)
                .map_err(|_| StoreError::InvalidMetadata("lock_mode utf8"))?,
        )?;

        let mut vault_key = [0_u8; VAULT_KEY_LEN];
        match mode {
            LockMode::Open => {
                if master_password.is_some() {
                    return Err(StoreError::PasswordNotExpected);
                }
                let raw = get_meta(&conn, "vault_key_plain")?
                    .ok_or(StoreError::InvalidMetadata("vault_key_plain missing"))?;
                if raw.len() != VAULT_KEY_LEN {
                    return Err(StoreError::InvalidMetadata("vault_key_plain length"));
                }
                vault_key.copy_from_slice(&raw);
            }
            LockMode::MasterPassword => {
                let password = master_password.ok_or(StoreError::MissingPassword)?;
                let salt = read_fixed_meta::<{ SALT_LEN }>(&conn, "kdf_salt")?;
                let memory_cost_kib = read_u32_meta(&conn, "kdf_memory_cost_kib")?;
                let time_cost = read_u32_meta(&conn, "kdf_time_cost")?;
                let parallelism = read_u32_meta(&conn, "kdf_parallelism")?;
                let wrapped = get_meta(&conn, "vault_key_wrapped")?
                    .ok_or(StoreError::InvalidMetadata("vault_key_wrapped missing"))?;
                let kek = derive_kek(
                    password,
                    salt,
                    KdfParams {
                        memory_cost_kib,
                        time_cost,
                        parallelism,
                    },
                )?;
                let plain = decrypt_with_key(&kek, &wrapped)?;
                if plain.len() != VAULT_KEY_LEN {
                    return Err(StoreError::InvalidMetadata("vault_key length"));
                }
                vault_key.copy_from_slice(&plain);
            }
        }

        Ok(Self { conn, vault_key })
    }
}
