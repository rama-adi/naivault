//! Devices paired with this vault (protocol v3 pairing codes) and the
//! "require pairing code" switch. Both live inside the vault so they travel
//! with it and serve the desktop app and the headless CLI alike. The page
//! layer encrypts the whole container, so the columns are plaintext.

use nvlhd::prelude::*;
use zeroize::Zeroizing;

use crate::error::StoreError;
use crate::records::{DEVICE_KEY_LEN, MAX_PAIRED_DEVICES, PairedDeviceRecord};
use crate::vault::{PAIRING_REQUIRED_KEY, Result, Vault};

impl Vault {
    pub fn pairing_required(&self) -> Result<bool> {
        Ok(self.setting(PAIRING_REQUIRED_KEY)?.as_deref() == Some("1"))
    }

    pub fn set_pairing_required(&mut self, required: bool) -> Result<()> {
        self.set_setting(PAIRING_REQUIRED_KEY, if required { "1" } else { "0" })
    }

    pub fn list_paired_devices(&self) -> Result<Vec<PairedDeviceRecord>> {
        Ok(self.c.raw_query(
            "SELECT id, name, created_at, last_seen FROM paired_devices
             ORDER BY created_at DESC, id",
            [],
            |row| {
                Ok(PairedDeviceRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                    last_seen: row.get(3)?,
                })
            },
        )?)
    }

    pub fn add_paired_device(
        &mut self,
        id: &str,
        name: &str,
        key: &[u8; DEVICE_KEY_LEN],
    ) -> Result<()> {
        self.add_paired_device_record(id, name, key, nvlhd::Timestamp::now().unix_secs(), None)
    }

    /// Adds a device with known timestamps (the `.naivl` upgrade).
    pub fn add_paired_device_record(
        &mut self,
        id: &str,
        name: &str,
        key: &[u8; DEVICE_KEY_LEN],
        created_at: i64,
        last_seen: Option<i64>,
    ) -> Result<()> {
        self.c.try_write(|tx| {
            let count = tx
                .raw_query_first("SELECT COUNT(*) FROM paired_devices", [], |row| {
                    row.get::<_, i64>(0)
                })?
                .unwrap_or(0);
            if count as usize >= MAX_PAIRED_DEVICES {
                return Err(StoreError::InvalidMetadata("too many paired devices"));
            }
            tx.raw_execute(
                "INSERT INTO paired_devices (id, name, key, created_at, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                nvlhd::rusqlite::params![id, name, key.as_slice(), created_at, last_seen],
            )?;
            Ok(())
        })
    }

    /// The key of a paired device, or `None` for an unknown (or removed) id.
    pub fn paired_device_key(&self, id: &str) -> Result<Option<Zeroizing<[u8; DEVICE_KEY_LEN]>>> {
        crate::vault::device_key(&self.c, id)
    }

    pub fn touch_paired_device(&mut self, id: &str) -> Result<()> {
        self.c.write(|tx| {
            tx.raw_execute(
                "UPDATE paired_devices SET last_seen = ?2 WHERE id = ?1",
                nvlhd::rusqlite::params![id, nvlhd::Timestamp::now().unix_secs()],
            )
            .map(|_| ())
        })?;
        Ok(())
    }

    pub fn remove_paired_device(&mut self, id: &str) -> Result<bool> {
        Ok(self.c.write(|tx| {
            tx.raw_execute("DELETE FROM paired_devices WHERE id = ?1", [id])
                .map(|changed| changed > 0)
        })?)
    }
}
