//! N-API object wrapping a [`core::Vault`] behind the same JS contract as
//! before: one open session, explicit close, and an optional mount on the
//! process's server. A legacy `.naivl` does not open here; it is upgraded
//! with [`NativeVaultUpgrader`] first.

use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use napi::Result;
use napi_derive::napi;

use naivault_core as core;

use super::{
    NativeCompressionBatch, NativeCompressionConfig, NativeMigrationBatch, NativePairedDevice,
    NativePairingStatus, NativeServerAccessRule, NativeServerConfig, NativeServerInfo,
    NativeTagRebuildBatch, NativeTagSummary, code_error, js_mount_config, js_port,
    map_replace_error, map_store_error, parse_lock_mode,
};

/// The process's one hub. Every vault store mounts on it, whichever worker
/// thread opened the store, so the app serves all its vaults on one port. It
/// stops once the last vault unmounts and starts again with the next one.
static HUB: LazyLock<Mutex<core::WeakHub>> = LazyLock::new(Mutex::default);

fn process_hub(port: Option<u16>) -> Result<core::Hub> {
    let mut hub = HUB
        .lock()
        .map_err(|_| code_error("native_failure", "hub mutex poisoned"))?;
    if let Some(running) = hub.upgrade() {
        return Ok(running);
    }
    let started =
        core::Hub::start(core::HubConfig { port, events: None }).map_err(map_store_error)?;
    *hub = started.downgrade();
    Ok(started)
}

#[napi]
pub struct NativeVaultStore {
    inner: Arc<Mutex<Option<core::Vault>>>,
    server: Mutex<Option<core::VaultMount>>,
}

#[napi]
impl NativeVaultStore {
    /// Creates a new, empty vault at `vault_path`. A vault already there is
    /// replaced, sidecars included (the save dialog asked the user to
    /// confirm); a file that is not a vault is refused. The caller ensures no
    /// open session uses that path.
    #[napi(factory)]
    pub fn create_vault(
        vault_path: String,
        lock_mode: String,
        password: Option<String>,
    ) -> Result<Self> {
        let mode = parse_lock_mode(&lock_mode)?;
        let path = Path::new(&vault_path);
        core::vault::remove_vault_files(path).map_err(map_replace_error)?;
        let store =
            core::Vault::create(path, mode, password.as_deref()).map_err(map_create_error)?;
        Ok(Self::new(store))
    }

    /// Opens an `.nvlhd` vault. A legacy `.naivl` fails with `legacy_vault`:
    /// upgrade it first.
    #[napi(factory)]
    pub fn open_vault(vault_path: String, password: Option<String>) -> Result<Self> {
        let path = Path::new(&vault_path);
        if !path.exists() {
            return Err(code_error("missing_file", "vault file does not exist"));
        }
        match core::vault::inspect(path) {
            Ok(core::vault::VaultFileKind::Container) => {}
            Ok(core::vault::VaultFileKind::Legacy) => {
                return Err(code_error(
                    "legacy_vault",
                    "this vault was made by an older NaiVault and must be upgraded before it opens",
                ));
            }
            Ok(_) => {
                return Err(code_error(
                    "invalid_vault",
                    "this file cannot be opened as a vault",
                ));
            }
            Err(error) => return Err(map_replace_error(error)),
        }
        let store = core::Vault::open(path, password.as_deref()).map_err(map_store_error)?;
        Ok(Self::new(store))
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

    /// Mounts the vault on the process's hub, starting the hub on
    /// `config.port` when no vault of the process is mounted yet.
    #[napi(js_name = "startServer")]
    pub fn start_server(&self, config: NativeServerConfig) -> Result<NativeServerInfo> {
        let mut server = self
            .server
            .lock()
            .map_err(|_| code_error("native_failure", "server mutex poisoned"))?;
        if let Some(existing) = server.as_ref() {
            return Ok(existing.into());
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
        let hub = process_hub(js_port(config.port)?)?;
        let handle = hub
            .mount(self.inner.clone(), js_mount_config(config))
            .map_err(map_store_error)?;
        let mut info = NativeServerInfo::from(&handle);
        if let Some((session_id, key)) = handle.take_owner_credentials() {
            info.owner_session_id = Some(session_id);
            info.owner_key = Some(key.to_vec().into());
        }
        *server = Some(handle);
        Ok(info)
    }

    /// The pairing switch, and the current code while the server runs with
    /// pairing on. Reading it may rotate an expired code.
    #[napi(js_name = "pairingStatus")]
    pub fn pairing_status(&self) -> Result<NativePairingStatus> {
        if let Some(handle) = self.server()?.as_ref() {
            return Ok(handle.pairing_status().into());
        }
        self.with_store(|store| {
            Ok(NativePairingStatus {
                required: store.pairing_required()?,
                available: store.lock_mode()? == core::LockMode::Open,
                code: None,
                expires_in_ms: None,
            })
        })
    }

    /// Turns "require pairing code" on or off; stored in the vault. Turning
    /// it on ends every client session of the running server.
    #[napi(js_name = "setPairingRequired")]
    pub fn set_pairing_required(&self, required: bool) -> Result<NativePairingStatus> {
        {
            let server = self.server()?;
            match server.as_ref() {
                Some(handle) => handle
                    .set_pairing_required(required)
                    .map_err(map_store_error)?,
                None => self.with_store(|store| store.set_pairing_required(required))?,
            }
        }
        self.pairing_status()
    }

    #[napi(js_name = "listPairedDevices")]
    pub fn list_paired_devices(&self) -> Result<Vec<NativePairedDevice>> {
        let devices = self.with_store(|store| store.list_paired_devices())?;
        Ok(devices.into_iter().map(Into::into).collect())
    }

    /// Forgets a paired device; its sessions on the running server end at once.
    #[napi(js_name = "removePairedDevice")]
    pub fn remove_paired_device(&self, device_id: String) -> Result<bool> {
        let server = self.server()?;
        match server.as_ref() {
            Some(handle) => handle
                .remove_paired_device(&device_id)
                .map_err(map_store_error),
            None => self.with_store(|store| store.remove_paired_device(&device_id)),
        }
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

    /// Shares the mounted vault on the LAN or takes it back to loopback only,
    /// in place: same mount id and owner session. Taking it back ends every
    /// client session.
    #[napi(js_name = "setServerLan")]
    pub fn set_server_lan(&self, enabled: bool) -> Result<NativeServerInfo> {
        let server = self.server()?;
        let Some(handle) = server.as_ref() else {
            return Err(code_error("closed_session", "vault server is not running"));
        };
        handle.set_lan_enabled(enabled).map_err(map_store_error)?;
        Ok(handle.into())
    }

    /// Applies a new access policy to the mounted vault in place: same mount
    /// id, same sessions — no restart.
    #[napi(js_name = "updateServerAccess")]
    pub fn update_server_access(
        &self,
        default_access: String,
        item_rules: Option<Vec<NativeServerAccessRule>>,
    ) -> Result<NativeServerInfo> {
        let server = self
            .server
            .lock()
            .map_err(|_| code_error("native_failure", "server mutex poisoned"))?;
        let Some(handle) = server.as_ref() else {
            return self.server_status();
        };
        let rules = item_rules
            .unwrap_or_default()
            .into_iter()
            .map(|rule| core::server::ServerAccessRule {
                image_id: rule.image_id,
                access: rule.access,
            })
            .collect::<Vec<_>>();
        handle
            .update_access(&default_access, &rules)
            .map_err(map_store_error)?;
        Ok(handle.into())
    }

    #[napi(js_name = "serverStatus")]
    pub fn server_status(&self) -> Result<NativeServerInfo> {
        let server = self
            .server
            .lock()
            .map_err(|_| code_error("native_failure", "server mutex poisoned"))?;
        Ok(match server.as_ref() {
            Some(handle) => handle.into(),
            None => core::server::ServerInfo {
                running: false,
                mount_id: None,
                port: None,
                local_address: None,
                network_addresses: Vec::new(),
                lan_enabled: false,
                auth_required: false,
                auth_mode: core::server::AuthMode::Open,
                discoverable_as: None,
            }
            .into(),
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
}

impl NativeVaultStore {
    fn new(store: core::Vault) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(store))),
            server: Mutex::new(None),
        }
    }

    fn server(&self) -> Result<std::sync::MutexGuard<'_, Option<core::VaultMount>>> {
        self.server
            .lock()
            .map_err(|_| code_error("native_failure", "server mutex poisoned"))
    }

    fn with_store<T>(
        &self,
        action: impl FnOnce(&mut core::Vault) -> std::result::Result<T, core::StoreError>,
    ) -> Result<T> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| code_error("native_failure", "vault mutex poisoned"))?;
        let store = guard
            .as_mut()
            .ok_or_else(|| code_error("closed_session", "vault session is closed"))?;
        action(store).map_err(map_store_error)
    }
}

/// Creating a vault: a folder or file that cannot be written reports
/// `read_only_vault`; the rest maps like any store error.
fn map_create_error(error: core::StoreError) -> napi::Error {
    if error.is_read_only() {
        return code_error(
            "read_only_vault",
            format!("cannot create a vault file in this folder: {error}"),
        );
    }
    map_store_error(error)
}

#[napi(object)]
pub struct NativeVaultFileInfo {
    /// `nvlhd`, `naivl` (a legacy vault to upgrade), `empty` or `other`.
    pub format: String,
    /// Whether unlocking needs the master password (vaults only).
    pub password_required: Option<bool>,
    /// For a legacy vault: where its upgrade goes.
    pub upgraded_path: Option<String>,
    /// For a legacy vault: whether that upgrade already exists.
    pub upgraded_exists: Option<bool>,
}

/// Tells vault formats apart without unlocking anything.
#[napi(js_name = "inspectVaultFile")]
pub fn inspect_vault_file(vault_path: String) -> Result<NativeVaultFileInfo> {
    let path = Path::new(&vault_path);
    let kind = core::vault::inspect(path).map_err(map_replace_error)?;
    Ok(match kind {
        core::vault::VaultFileKind::Container => NativeVaultFileInfo {
            format: "nvlhd".into(),
            password_required: Some(
                core::vault::nvlhd::Container::peek(path)
                    .map_err(|error| map_store_error(error.into()))?
                    .has_password(),
            ),
            upgraded_path: None,
            upgraded_exists: None,
        },
        core::vault::VaultFileKind::Legacy => {
            let target = core::vault::legacy::upgraded_path(path);
            NativeVaultFileInfo {
                format: "naivl".into(),
                password_required: Some(
                    core::vault::legacy::legacy_lock_mode(path).map_err(map_store_error)?
                        == core::LockMode::MasterPassword,
                ),
                upgraded_exists: Some(target.exists()),
                upgraded_path: Some(target.to_string_lossy().into_owned()),
            }
        }
        core::vault::VaultFileKind::Empty => NativeVaultFileInfo {
            format: "empty".into(),
            password_required: None,
            upgraded_path: None,
            upgraded_exists: None,
        },
        core::vault::VaultFileKind::Other => NativeVaultFileInfo {
            format: "other".into(),
            password_required: None,
            upgraded_path: None,
            upgraded_exists: None,
        },
    })
}

#[napi(object)]
pub struct NativeUpgradeBatch {
    /// `migrating`, `converting`, `verifying` or `done`.
    pub phase: String,
    pub processed: u32,
    pub total: u32,
    pub finalized: bool,
}

/// Upgrades a legacy `.naivl` into a `.nvlhd`, a bounded step at a time so
/// a worker can report progress. Resumes an interrupted upgrade; the
/// `.naivl` is kept.
#[napi]
pub struct NativeVaultUpgrader {
    inner: Mutex<Option<core::vault::legacy::Upgrader>>,
    target: String,
}

#[napi]
impl NativeVaultUpgrader {
    /// Unlocks `legacy_path`; the upgrade is written to `target_path`
    /// (default: the same name with `.nvlhd`), which must not exist.
    #[napi(factory)]
    pub fn open(
        legacy_path: String,
        password: Option<String>,
        target_path: Option<String>,
    ) -> Result<Self> {
        let legacy = Path::new(&legacy_path);
        let target = target_path
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| core::vault::legacy::upgraded_path(legacy));
        let upgrader = core::vault::legacy::Upgrader::open(legacy, password.as_deref(), &target)
            .map_err(map_store_error)?;
        Ok(Self {
            inner: Mutex::new(Some(upgrader)),
            target: target.to_string_lossy().into_owned(),
        })
    }

    #[napi(getter, js_name = "targetPath")]
    pub fn target_path(&self) -> String {
        self.target.clone()
    }

    /// Does up to `limit` images of work and reports where the upgrade is.
    #[napi]
    pub fn step(&self, limit: u32) -> Result<NativeUpgradeBatch> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| code_error("native_failure", "upgrader mutex poisoned"))?;
        let upgrader = guard
            .as_mut()
            .ok_or_else(|| code_error("closed_session", "upgrade is closed"))?;
        let batch = upgrader.step(limit as usize).map_err(map_store_error)?;
        Ok(NativeUpgradeBatch {
            phase: batch.phase.as_str().into(),
            processed: batch.processed,
            total: batch.total,
            finalized: batch.finalized,
        })
    }

    /// Releases both vaults. An unfinished upgrade resumes next time.
    #[napi]
    pub fn close(&self) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| code_error("native_failure", "upgrader mutex poisoned"))?;
        *guard = None;
        Ok(())
    }
}
