//! Devices paired with this vault (protocol v3 pairing codes) and the
//! "require pairing code" switch. Both live inside the vault so they travel
//! with it and serve the desktop app and the headless CLI alike.
//!
//! The `paired_devices` table is created on the first pairing, not on open:
//! opening must keep working for read-only vaults, which cannot gain tables.
//! Until then every read treats the table as empty.

use super::*;
use zeroize::Zeroizing;

const PAIRING_REQUIRED_KEY: &str = "pairing_required";
/// More than any household needs; keeps the table (and the list a host
/// renders) small even if something pairs in a loop.
pub const MAX_PAIRED_DEVICES: usize = 100;
pub const DEVICE_KEY_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairedDeviceRecord {
    pub id: String,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds of the last login with this device's key, if any.
    pub last_seen: Option<i64>,
}

impl VaultStore {
    /// A stable, non-secret identifier of this vault, the same for every
    /// copy of the file: clients key their stored device credentials by it.
    /// Derived (with domain separation) from the vault key, so it needs no
    /// write and reveals nothing about the key.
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
        Ok(get_meta(&self.conn, PAIRING_REQUIRED_KEY)?.as_deref() == Some(b"1"))
    }

    pub fn set_pairing_required(&self, required: bool) -> Result<(), StoreError> {
        set_meta(
            &self.conn,
            PAIRING_REQUIRED_KEY,
            if required { b"1" } else { b"0" },
        )
    }

    fn has_paired_devices_table(&self) -> Result<bool, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name = 'paired_devices'",
            [],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn list_paired_devices(&self) -> Result<Vec<PairedDeviceRecord>, StoreError> {
        if !self.has_paired_devices_table()? {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id, name, created_at, last_seen FROM paired_devices
             ORDER BY created_at DESC, id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(id, name, created_at, last_seen)| {
                Ok(PairedDeviceRecord {
                    id,
                    name: self.decrypt_string(&name)?,
                    created_at,
                    last_seen,
                })
            })
            .collect()
    }

    /// Records a newly paired device. The key is stored encrypted with the
    /// vault key, like every other secret-bearing column.
    pub fn add_paired_device(
        &self,
        id: &str,
        name: &str,
        key: &[u8; DEVICE_KEY_LEN],
    ) -> Result<(), StoreError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS paired_devices (
                id TEXT PRIMARY KEY,
                name BLOB NOT NULL,
                key BLOB NOT NULL,
                created_at INTEGER NOT NULL,
                last_seen INTEGER NULL
            );",
        )?;
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM paired_devices", [], |row| row.get(0))?;
        if count as usize >= MAX_PAIRED_DEVICES {
            return Err(StoreError::InvalidMetadata("too many paired devices"));
        }
        self.conn.execute(
            "INSERT INTO paired_devices (id, name, key, created_at, last_seen)
             VALUES (?1, ?2, ?3, ?4, NULL)",
            params![
                id,
                self.encrypt_string(name)?,
                self.encrypt_bytes(key)?,
                unix_timestamp_now()
            ],
        )?;
        Ok(())
    }

    /// The key of a paired device, or `None` for an unknown (or removed) id.
    pub fn paired_device_key(
        &self,
        id: &str,
    ) -> Result<Option<Zeroizing<[u8; DEVICE_KEY_LEN]>>, StoreError> {
        if !self.has_paired_devices_table()? {
            return Ok(None);
        }
        let encrypted: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT key FROM paired_devices WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(encrypted) = encrypted else {
            return Ok(None);
        };
        let plain = Zeroizing::new(self.decrypt_bytes(&encrypted)?);
        let mut key = Zeroizing::new([0_u8; DEVICE_KEY_LEN]);
        if plain.len() != DEVICE_KEY_LEN {
            return Err(StoreError::InvalidMetadata("paired device key length"));
        }
        key.copy_from_slice(&plain);
        Ok(Some(key))
    }

    pub fn touch_paired_device(&self, id: &str) -> Result<(), StoreError> {
        if !self.has_paired_devices_table()? {
            return Ok(());
        }
        self.conn.execute(
            "UPDATE paired_devices SET last_seen = ?2 WHERE id = ?1",
            params![id, unix_timestamp_now()],
        )?;
        Ok(())
    }

    pub fn remove_paired_device(&self, id: &str) -> Result<bool, StoreError> {
        if !self.has_paired_devices_table()? {
            return Ok(false);
        }
        Ok(self
            .conn
            .execute("DELETE FROM paired_devices WHERE id = ?1", params![id])?
            > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> VaultStore {
        VaultStore::create(Connection::open_in_memory().unwrap(), LockMode::Open, None).unwrap()
    }

    #[test]
    fn devices_roundtrip_with_encrypted_columns() {
        let store = store();
        assert!(store.list_paired_devices().unwrap().is_empty());
        assert!(store.paired_device_key("missing").unwrap().is_none());
        assert!(!store.remove_paired_device("missing").unwrap());
        store.touch_paired_device("missing").unwrap();

        store
            .add_paired_device("dev-1", "Laptop", &[9; 32])
            .unwrap();
        assert_eq!(*store.paired_device_key("dev-1").unwrap().unwrap(), [9; 32]);
        let raw: (Vec<u8>, Vec<u8>) = store
            .conn
            .query_row("SELECT name, key FROM paired_devices", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert!(!raw.0.windows(6).any(|window| window == b"Laptop"));
        assert!(!raw.1.windows(32).any(|window| window == [9; 32]));

        let listed = store.list_paired_devices().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].id.as_str(), listed[0].name.as_str()),
            ("dev-1", "Laptop")
        );
        assert_eq!(listed[0].last_seen, None);
        store.touch_paired_device("dev-1").unwrap();
        assert!(store.list_paired_devices().unwrap()[0].last_seen.is_some());

        assert!(store.remove_paired_device("dev-1").unwrap());
        assert!(store.paired_device_key("dev-1").unwrap().is_none());
    }

    #[test]
    fn device_count_is_bounded() {
        let store = store();
        for index in 0..MAX_PAIRED_DEVICES {
            store
                .add_paired_device(&format!("dev-{index}"), "d", &[1; 32])
                .unwrap();
        }
        assert!(store.add_paired_device("one-more", "d", &[1; 32]).is_err());
    }

    #[test]
    fn pairing_switch_persists_and_vault_id_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing.naivl");
        let store =
            VaultStore::create(Connection::open(&path).unwrap(), LockMode::Open, None).unwrap();
        let id = store.vault_id();
        assert_eq!(id.len(), 22);
        assert!(!store.pairing_required().unwrap());
        store.set_pairing_required(true).unwrap();
        drop(store);
        let store = VaultStore::unlock(Connection::open(&path).unwrap(), None).unwrap();
        assert!(store.pairing_required().unwrap());
        assert_eq!(store.vault_id(), id);
        // Another vault gets another id.
        let other = VaultStore::create(Connection::open_in_memory().unwrap(), LockMode::Open, None)
            .unwrap();
        assert_ne!(other.vault_id(), id);
    }
}
