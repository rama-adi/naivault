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

        let journal_mode = journal::configure_journal_mode(&conn);
        let vault_key = journal::close_on_error(&conn, journal_mode, || {
            Self::write_new_vault(&conn, lock_mode, master_password, kdf)
        })?;
        Self::from_parts(conn, vault_key, journal_mode)
    }

    fn write_new_vault(
        conn: &Connection,
        lock_mode: LockMode,
        master_password: Option<&str>,
        kdf: KdfParams,
    ) -> Result<[u8; VAULT_KEY_LEN], StoreError> {
        initialize_schema(conn)?;
        migration::apply_v3_indexes(conn)?;
        let vault_key = new_vault_key();

        write_current_schema_version(conn)?;
        write_backcompat_target(conn, None)?;
        set_meta(conn, "compression_algorithm", b"none")?;
        set_meta(conn, "lock_mode", lock_mode.as_str().as_bytes())?;
        match lock_mode {
            LockMode::Open => {
                set_meta(conn, "vault_key_plain", &vault_key)?;
            }
            LockMode::MasterPassword => {
                let password = master_password.ok_or(StoreError::MissingPassword)?;
                let salt = new_salt();
                let kek = derive_kek(password, salt, kdf)?;
                let wrapped = encrypt_with_key(&kek, &vault_key)?;

                set_meta(conn, "kdf_salt", &salt)?;
                set_meta(
                    conn,
                    "kdf_memory_cost_kib",
                    &kdf.memory_cost_kib.to_le_bytes(),
                )?;
                set_meta(conn, "kdf_time_cost", &kdf.time_cost.to_le_bytes())?;
                set_meta(conn, "kdf_parallelism", &kdf.parallelism.to_le_bytes())?;
                set_meta(conn, "vault_key_wrapped", &wrapped)?;
            }
        }
        Ok(vault_key)
    }

    pub fn unlock(conn: Connection, master_password: Option<&str>) -> Result<Self, StoreError> {
        // Before any other access: a vault moved onto a network share may
        // still be in WAL mode from its last local session.
        let journal_mode = journal::configure_journal_mode(&conn);
        let vault_key = journal::close_on_error(&conn, journal_mode, || {
            Self::read_vault_key(&conn, master_password)
        })?;
        Self::from_parts(conn, vault_key, journal_mode)
    }

    fn read_vault_key(
        conn: &Connection,
        master_password: Option<&str>,
    ) -> Result<[u8; VAULT_KEY_LEN], StoreError> {
        initialize_schema(conn)?;
        let mode_raw =
            get_meta(conn, "lock_mode")?.ok_or(StoreError::InvalidMetadata("lock_mode missing"))?;
        let mode = LockMode::parse(
            std::str::from_utf8(&mode_raw)
                .map_err(|_| StoreError::InvalidMetadata("lock_mode utf8"))?,
        )?;

        Ok(match mode {
            LockMode::Open => {
                if master_password.is_some() {
                    return Err(StoreError::PasswordNotExpected);
                }
                read_fixed_meta::<VAULT_KEY_LEN>(conn, "vault_key_plain")?
            }
            LockMode::MasterPassword => {
                let password = master_password.ok_or(StoreError::MissingPassword)?;
                let salt = read_fixed_meta::<{ SALT_LEN }>(conn, "kdf_salt")?;
                let wrapped = get_meta(conn, "vault_key_wrapped")?
                    .ok_or(StoreError::InvalidMetadata("vault_key_wrapped missing"))?;
                let kek = derive_kek(
                    password,
                    salt,
                    KdfParams {
                        memory_cost_kib: read_u32_meta(conn, "kdf_memory_cost_kib")?,
                        time_cost: read_u32_meta(conn, "kdf_time_cost")?,
                        parallelism: read_u32_meta(conn, "kdf_parallelism")?,
                    },
                )?;
                decrypt_with_key(&kek, &wrapped)?
                    .try_into()
                    .map_err(|_| StoreError::InvalidMetadata("vault_key length"))?
            }
        })
    }

    /// How this vault unlocks: open, or with its master password.
    pub fn lock_mode(&self) -> Result<LockMode, StoreError> {
        let raw = get_meta(&self.conn, "lock_mode")?
            .ok_or(StoreError::InvalidMetadata("lock_mode missing"))?;
        LockMode::parse(
            std::str::from_utf8(&raw).map_err(|_| StoreError::InvalidMetadata("lock_mode utf8"))?,
        )
    }

    fn from_parts(
        conn: Connection,
        vault_key: [u8; VAULT_KEY_LEN],
        journal_mode: journal::JournalMode,
    ) -> Result<Self, StoreError> {
        // Inserts, deletes, index patches and tag rebuilds together keep more
        // cached statements alive than rusqlite's default of 16.
        conn.set_prepared_statement_cache_capacity(64);
        Ok(Self {
            conn,
            cipher: crypto_helpers::VaultCipher::new(&vault_key)?,
            vault_key,
            link_index: Default::default(),
            journal_mode,
        })
    }
}
