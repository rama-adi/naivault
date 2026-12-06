//! Upgrading a `.naivl` into a `.nvlhd` (§9):
//!
//! 1. Open the legacy vault. If it needs a schema migration and cannot be
//!    written, migrate a temporary copy instead.
//! 2. Migrate v1 -> v2 -> v3 in place with the existing batch migrations
//!    and `backcompat_target = 1` (no discard, no VACUUM), so the upgraded
//!    `.naivl` still opens in older builds.
//! 3. Write `<target>.partial`, marked `INCOMPLETE`: the same vault key and
//!    key slot (so the vault id, and with it every paired client, carries
//!    over), settings, devices, categories, tags, then images in batches,
//!    payloads copied still compressed. A rerun resumes where it stopped.
//! 4. Verify counts, memberships, tag sets and every stream digest against
//!    freshly decrypted legacy bytes; clear `INCOMPLETE`; rename into place.
//!
//! The `.naivl` is left untouched after its migration; the user removes it.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use nvlhd::prelude::*;
use nvlhd::{CollectionId, KdfParams, KeySlot, NewCollection, NewObject, NewTag, TagIdBuf};
use rusqlite::Connection;
use zeroize::Zeroizing;

use crate::error::StoreError;
use crate::legacy::connection::configure_connection;
use crate::legacy::export::{ExportedImage, StoredPayload};
use crate::legacy::store::VaultStore;
use crate::vault::{
    COMPRESSION_KEY, CONVERTED_FROM_KEY, IMAGE_STREAM, METADATA, NAIVAULT_APP_ID,
    ORIGINAL_SIZE_KEY, PAIRING_REQUIRED_KEY, THUMB_STREAM, Vault,
};

type Result<T, E = StoreError> = std::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradePhase {
    /// The `.naivl` schema migration (v1/v2 -> v3).
    Migrating,
    /// Copying images into the new container.
    Converting,
    /// Checking the copy against the original.
    Verifying,
    /// The `.nvlhd` is in place.
    Done,
}

impl UpgradePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Migrating => "migrating",
            Self::Converting => "converting",
            Self::Verifying => "verifying",
            Self::Done => "done",
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpgradeBatch {
    pub phase: UpgradePhase,
    pub processed: u32,
    pub total: u32,
    pub finalized: bool,
}

/// The `.nvlhd` path an upgrade of `legacy` writes: same folder and name,
/// new extension.
pub fn upgraded_path(legacy: &Path) -> PathBuf {
    legacy.with_extension(crate::VAULT_EXTENSION)
}

fn partial_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// Whether `path` looks like a legacy SQLite vault.
pub fn is_legacy_vault(path: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut header = [0_u8; 16];
    let mut file = std::fs::File::open(path)?;
    match file.read_exact(&mut header) {
        Ok(()) => Ok(&header == b"SQLite format 3\0"),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

fn open_legacy(path: &Path, password: Option<&str>) -> Result<VaultStore> {
    let conn = Connection::open(path)?;
    configure_connection(&conn)?;
    VaultStore::unlock(conn, password)
}

/// Whether the folder and file allow the in-place migration's writes.
fn writable_in_place(path: &Path) -> bool {
    let file_ok = std::fs::OpenOptions::new().write(true).open(path).is_ok();
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    let probe = dir
        .unwrap_or(Path::new("."))
        .join(format!(".naivault-probe-{}", uuid::Uuid::new_v4().simple()));
    let dir_ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    file_ok && dir_ok
}

/// Copies a vault and its SQLite sidecars to a fresh temporary path.
fn temp_copy(path: &Path) -> Result<PathBuf> {
    let copy = std::env::temp_dir().join(format!(
        "naivault-upgrade-{}.naivl",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::copy(path, &copy)?;
    make_writable(&copy)?;
    for suffix in crate::legacy::connection::VAULT_SIDECAR_SUFFIXES {
        let sidecar = crate::legacy::connection::vault_sidecar_path(path, suffix);
        if sidecar.exists() {
            let to = crate::legacy::connection::vault_sidecar_path(&copy, suffix);
            std::fs::copy(&sidecar, &to)?;
            make_writable(&to)?;
        }
    }
    Ok(copy)
}

/// `fs::copy` carries the source's permissions over; the copy must be
/// writable for the migration.
fn make_writable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let mut permissions = std::fs::metadata(path)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

fn plain_size(payload: &StoredPayload) -> Result<u64> {
    if let Some(size) = payload.original_size.filter(|size| *size >= 0) {
        return Ok(size as u64);
    }
    if payload.codec == 0 {
        return Ok(payload.bytes.len() as u64);
    }
    // Rows written before sizes were recorded: decode once to learn it.
    let plain = zstd::decode_all(payload.bytes.as_slice())
        .map_err(|_| StoreError::InvalidMetadata("legacy payload decompress"))?;
    Ok(plain.len() as u64)
}

/// The codec of a legacy payload's code.
fn legacy_codec(code: i64) -> Result<Codec> {
    match code {
        0 => Ok(Codec::None),
        1 => Ok(Codec::Zstd),
        2 => Ok(Codec::ZstdMax),
        _ => Err(StoreError::InvalidMetadata("legacy payload codec")),
    }
}

fn encoded(payload: StoredPayload) -> Result<Encoded> {
    let size = plain_size(&payload)?;
    let codec = legacy_codec(payload.codec)?;
    Ok(Encoded::from_parts(codec, payload.bytes, size)?)
}

/// Upgrades a `.naivl` step by step; see the module docs.
pub struct Upgrader {
    legacy: Option<VaultStore>,
    legacy_path: PathBuf,
    temp_copy: Option<PathBuf>,
    target: PathBuf,
    partial: PathBuf,
    password: Option<String>,
    vault: Option<Vault>,
    /// Legacy caption id -> tag id in the new container.
    tag_ids: HashMap<String, TagIdBuf>,
    image_ids: Vec<String>,
    next: usize,
    phase: UpgradePhase,
}

impl Upgrader {
    /// Unlocks the `.naivl` at `legacy_path`; the result goes to `target`.
    pub fn open(legacy_path: &Path, password: Option<&str>, target: &Path) -> Result<Self> {
        if target.exists() {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} already exists", target.display()),
            )));
        }
        let mut legacy_path = legacy_path.to_path_buf();
        let mut temp = None;
        let mut legacy = match open_legacy(&legacy_path, password) {
            Ok(store) => store,
            Err(error) if error.is_read_only() => {
                let copy = temp_copy(&legacy_path)?;
                temp = Some(copy.clone());
                legacy_path = copy;
                open_legacy(&legacy_path, password)?
            }
            Err(error) => return Err(error),
        };
        if temp.is_none() && legacy.needs_schema_migration()? && !writable_in_place(&legacy_path) {
            drop(legacy);
            let copy = temp_copy(&legacy_path)?;
            temp = Some(copy.clone());
            legacy_path = copy;
            legacy = open_legacy(&legacy_path, password)?;
        }
        let phase = if legacy.needs_schema_migration()? {
            UpgradePhase::Migrating
        } else {
            UpgradePhase::Converting
        };
        Ok(Self {
            legacy: Some(legacy),
            legacy_path,
            temp_copy: temp,
            target: target.to_path_buf(),
            partial: partial_path(target),
            password: password.map(str::to_owned),
            vault: None,
            tag_ids: HashMap::new(),
            image_ids: Vec::new(),
            next: 0,
            phase,
        })
    }

    pub fn target(&self) -> &Path {
        &self.target
    }

    pub fn phase(&self) -> UpgradePhase {
        self.phase
    }

    fn legacy(&self) -> Result<&VaultStore> {
        self.legacy
            .as_ref()
            .ok_or(StoreError::Internal("legacy vault closed"))
    }

    fn vault(&self) -> Result<&Vault> {
        self.vault
            .as_ref()
            .ok_or(StoreError::Internal("upgrade target not open"))
    }

    /// Runs the upgrade to the end, reporting each step.
    pub fn run(mut self, limit: usize, mut progress: impl FnMut(&UpgradeBatch)) -> Result<PathBuf> {
        loop {
            let batch = self.step(limit)?;
            progress(&batch);
            if batch.finalized {
                return Ok(self.target.clone());
            }
        }
    }

    /// Does one bounded piece of work (`limit` images at most).
    pub fn step(&mut self, limit: usize) -> Result<UpgradeBatch> {
        let limit = limit.max(1);
        match self.phase {
            UpgradePhase::Migrating => {
                let batch = self.legacy()?.migrate_batch(limit)?;
                if batch.finalized {
                    self.phase = UpgradePhase::Converting;
                }
                Ok(UpgradeBatch {
                    phase: UpgradePhase::Migrating,
                    processed: batch.processed,
                    total: batch.total,
                    finalized: false,
                })
            }
            UpgradePhase::Converting => {
                if self.vault.is_none() {
                    self.prepare()?;
                }
                let end = (self.next + limit).min(self.image_ids.len());
                let ids = self.image_ids[self.next..end].to_vec();
                self.copy_images(&ids)?;
                self.next = end;
                let total = self.image_ids.len() as u32;
                if self.next >= self.image_ids.len() {
                    self.phase = UpgradePhase::Verifying;
                    self.next = 0;
                }
                Ok(UpgradeBatch {
                    phase: UpgradePhase::Converting,
                    processed: end as u32,
                    total,
                    finalized: false,
                })
            }
            UpgradePhase::Verifying => {
                if self.next == 0 {
                    self.verify_totals()?;
                }
                let end = (self.next + limit).min(self.image_ids.len());
                for id in &self.image_ids[self.next..end] {
                    self.verify_image(id)?;
                }
                self.next = end;
                let total = self.image_ids.len() as u32;
                if self.next >= self.image_ids.len() {
                    self.finish()?;
                    self.phase = UpgradePhase::Done;
                    return Ok(UpgradeBatch {
                        phase: UpgradePhase::Done,
                        processed: total,
                        total,
                        finalized: true,
                    });
                }
                Ok(UpgradeBatch {
                    phase: UpgradePhase::Verifying,
                    processed: end as u32,
                    total,
                    finalized: false,
                })
            }
            UpgradePhase::Done => {
                let total = self.image_ids.len() as u32;
                Ok(UpgradeBatch {
                    phase: UpgradePhase::Done,
                    processed: total,
                    total,
                    finalized: true,
                })
            }
        }
    }

    /// Creates (or reopens, to resume) the partial container and copies
    /// everything but the images.
    fn prepare(&mut self) -> Result<()> {
        let legacy = self.legacy()?;
        let vault_id = legacy.vault_id();
        let material = legacy.key_material()?;
        let mut vault = match self.reopen_partial(&vault_id)? {
            Some(vault) => vault,
            None => {
                let _ = std::fs::remove_file(&self.partial);
                for sidecar in nvlhd_sidecars(&self.partial) {
                    let _ = std::fs::remove_file(sidecar);
                }
                let vault_key = Zeroizing::new(material.vault_key);
                let slot = match material.wrapped {
                    None => KeySlot::unprotected(&vault_key),
                    Some((kdf, salt, wrapped)) => KeySlot::wrapped_password(
                        KdfParams {
                            memory_cost_kib: kdf.memory_cost_kib,
                            time_cost: kdf.time_cost,
                            parallelism: kdf.parallelism,
                        },
                        salt,
                        &wrapped,
                    )?,
                };
                let mut c = Container::options()
                    .existing_key(vault_key, slot)
                    .app_id(NAIVAULT_APP_ID)
                    .incomplete()
                    .create(&self.partial)?;
                // Before wrapping: the vault reads its id from this.
                c.write(|tx| tx.set_app_setting(CONVERTED_FROM_KEY, &vault_id))?;
                Vault::from_container(c)?
            }
        };
        if vault.vault_id() != vault_id {
            return Err(StoreError::Internal("converted vault id differs"));
        }

        let legacy = self.legacy()?;
        let (compression, original_size, pairing_required) = legacy.export_settings()?;
        let categories = legacy.export_categories()?;
        let captions = legacy.export_captions()?;
        let devices = legacy.export_devices()?;
        self.image_ids = legacy.export_image_ids()?;

        let existing_categories = vault
            .container()
            .collections()?
            .into_iter()
            .map(|collection| collection.id.into_string())
            .collect::<BTreeSet<_>>();
        let existing_devices = vault
            .list_paired_devices()?
            .into_iter()
            .map(|device| device.id)
            .collect::<BTreeSet<_>>();
        let tag_ids = vault.container_mut().write(|tx| {
            if let Some(value) = &compression {
                tx.set_app_setting(COMPRESSION_KEY, value)?;
            }
            if let Some(value) = &original_size {
                tx.set_app_setting(ORIGINAL_SIZE_KEY, value)?;
            }
            tx.set_app_setting(
                PAIRING_REQUIRED_KEY,
                if pairing_required { "1" } else { "0" },
            )?;
            for (id, title, created_at) in &categories {
                if !existing_categories.contains(id) {
                    tx.create_collection(
                        NewCollection::new(title)
                            .id(CollectionId::new(id))
                            .created_at(Timestamp::from_unix_secs(*created_at)),
                    )?;
                }
            }
            let mut tag_ids = HashMap::with_capacity(captions.len());
            for caption in &captions {
                let id = tx.ensure_tag(
                    NewTag::new(&caption.caption_type, &caption.text)
                        .id(TagId::new(&caption.id))
                        .created_at(Timestamp::from_unix_secs(caption.created_at)),
                )?;
                tag_ids.insert(caption.id.clone(), id);
            }
            for device in devices.iter().filter(|d| !existing_devices.contains(&d.id)) {
                tx.raw_execute(
                    "INSERT INTO paired_devices (id, name, key, created_at, last_seen)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![
                        device.id,
                        device.name,
                        device.key.as_slice(),
                        device.created_at,
                        device.last_seen
                    ],
                )?;
            }
            Ok(tag_ids)
        })?;
        self.tag_ids = tag_ids;
        self.vault = Some(vault);
        Ok(())
    }

    fn reopen_partial(&self, vault_id: &str) -> Result<Option<Vault>> {
        if !self.partial.exists() {
            return Ok(None);
        }
        let mut options = Container::options().app_id(NAIVAULT_APP_ID).incomplete();
        if let Some(password) = &self.password {
            options = options.password(password);
        }
        let Ok(c) = options.open(&self.partial) else {
            return Ok(None);
        };
        if !c.header().incomplete
            || c.app_setting_str(CONVERTED_FROM_KEY)?.as_deref() != Some(vault_id)
        {
            return Ok(None);
        }
        Ok(Some(Vault::from_container(c)?))
    }

    fn copy_images(&mut self, ids: &[String]) -> Result<()> {
        let mut exported = Vec::with_capacity(ids.len());
        {
            let vault = self.vault()?;
            let legacy = self.legacy()?;
            for id in ids {
                if vault.container().object(ObjectId::new(id))?.is_some() {
                    continue;
                }
                exported.push(encoded_payloads(legacy.export_image(id)?)?);
            }
        }
        if exported.is_empty() {
            return Ok(());
        }
        let tag_ids = &self.tag_ids;
        let vault = self
            .vault
            .as_mut()
            .ok_or(StoreError::Internal("upgrade target not open"))?;
        vault.container_mut().write(|tx| {
            for (image, payload, thumbnail) in &exported {
                let id = ObjectId::new(&image.id);
                tx.create_object(
                    NewObject::new(&image.kind)
                        .id(id)
                        .created_at(Timestamp::from_unix_secs(image.created_at)),
                )?;
                tx.write_stream(id, IMAGE_STREAM).encoded(payload)?;
                if let Some(thumbnail) = thumbnail {
                    tx.write_stream(id, THUMB_STREAM).encoded(thumbnail)?;
                }
                if let Some(json) = &image.metadata_json {
                    tx.put_meta(id, METADATA, json.as_bytes(), Codec::Zstd)?;
                }
                for (caption_id, chara_idx) in &image.caption_links {
                    let Some(tag) = tag_ids.get(caption_id) else {
                        continue;
                    };
                    match chara_idx {
                        Some(index) => tx.link_tag_qualified(id, tag, *index)?,
                        None => tx.link_tag(id, tag)?,
                    };
                }
                for category in &image.category_ids {
                    tx.add_to_collection(id, CollectionId::new(category))?;
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    fn verify_totals(&self) -> Result<()> {
        let vault = self.vault()?;
        let legacy = self.legacy()?;
        if vault.image_count()? as usize != self.image_ids.len() {
            return Err(mismatch("upgrade verification failed: image count"));
        }
        let legacy_categories = legacy.export_categories()?;
        let categories = vault.load_categories()?;
        if legacy_categories.len() != categories.len() {
            return Err(mismatch("upgrade verification failed: category count"));
        }
        Ok(())
    }

    fn verify_image(&self, id: &str) -> Result<()> {
        let vault = self.vault()?;
        let legacy = self.legacy()?;
        let image = legacy.export_image(id)?;
        let c = vault.container();
        let oid = ObjectId::new(id);
        let object = c
            .object(oid)?
            .ok_or_else(|| mismatch("upgrade verification failed: missing image"))?;
        if object.kind != image.kind || object.created_at.unix_secs() != image.created_at {
            return Err(mismatch("upgrade verification failed: image record"));
        }
        let stream = c
            .stream(oid, IMAGE_STREAM)
            .info()?
            .ok_or_else(|| mismatch("upgrade verification failed: missing image stream"))?;
        if stream.digest != nvlhd::content_digest(&image.image.bytes)
            || stream.codec != legacy_codec(image.image.codec)?
        {
            return Err(mismatch("upgrade verification failed: image payload"));
        }
        match (&image.thumbnail, c.stream(oid, THUMB_STREAM).info()?) {
            (None, None) => {}
            (Some(legacy_thumb), Some(stream))
                if stream.digest == nvlhd::content_digest(&legacy_thumb.bytes) => {}
            _ => return Err(mismatch("upgrade verification failed: thumbnail payload")),
        }
        if vault.load_image_metadata_json(id)? != image.metadata_json {
            return Err(mismatch("upgrade verification failed: metadata"));
        }
        let legacy_categories = image.category_ids.iter().cloned().collect::<BTreeSet<_>>();
        let categories = c
            .collection_ids(oid)?
            .into_iter()
            .map(|id| id.into_string())
            .collect::<BTreeSet<_>>();
        if legacy_categories != categories {
            return Err(mismatch("upgrade verification failed: category membership"));
        }
        let legacy_tags = image
            .caption_links
            .iter()
            .filter_map(|(caption, idx)| self.tag_ids.get(caption).map(|tag| (tag.clone(), *idx)))
            .collect::<BTreeSet<_>>();
        let tags = c
            .tag_links(oid)?
            .into_iter()
            .map(|link| (link.tag, link.qualifier))
            .collect::<BTreeSet<_>>();
        if legacy_tags != tags {
            return Err(mismatch("upgrade verification failed: tag set"));
        }
        Ok(())
    }

    /// Clears `INCOMPLETE`, closes the container and moves it into place.
    fn finish(&mut self) -> Result<()> {
        let mut vault = self
            .vault
            .take()
            .ok_or(StoreError::Internal("upgrade target not open"))?;
        vault.container_mut().mark_complete()?;
        vault.close()?;
        if self.target.exists() {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} already exists", self.target.display()),
            )));
        }
        std::fs::rename(&self.partial, &self.target)?;
        if let Some(dir) = self.target.parent() {
            #[cfg(unix)]
            if let Ok(dir) = std::fs::File::open(if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            }) {
                let _ = dir.sync_all();
            }
            let _ = dir;
        }
        self.legacy = None;
        if let Some(copy) = self.temp_copy.take() {
            remove_temp_copy(&copy);
        }
        let _ = &self.legacy_path;
        Ok(())
    }
}

impl Drop for Upgrader {
    fn drop(&mut self) {
        // A temporary copy is only worth keeping while the upgrade can
        // resume from it in this process.
        self.legacy = None;
        if let Some(copy) = self.temp_copy.take() {
            remove_temp_copy(&copy);
        }
    }
}

/// The files a container can leave next to itself: its write-ahead log
/// and rollback journal.
fn nvlhd_sidecars(path: &Path) -> [PathBuf; 2] {
    ["-wal", "-journal"].map(|suffix| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    })
}

fn mismatch(what: &'static str) -> StoreError {
    StoreError::Internal(what)
}

type Payloads = (ExportedImage, Encoded, Option<Encoded>);

fn encoded_payloads(mut image: ExportedImage) -> Result<Payloads> {
    let payload = encoded(std::mem::replace(
        &mut image.image,
        StoredPayload {
            bytes: Vec::new(),
            codec: 0,
            original_size: None,
        },
    ))?;
    let thumbnail = image.thumbnail.take().map(encoded).transpose()?;
    Ok((image, payload, thumbnail))
}

/// Upgrades `legacy_path` to `target` in one call.
pub fn upgrade(
    legacy_path: &Path,
    password: Option<&str>,
    target: &Path,
    progress: impl FnMut(&UpgradeBatch),
) -> Result<PathBuf> {
    Upgrader::open(legacy_path, password, target)?.run(256, progress)
}

/// How a legacy vault unlocks, read without its key.
pub fn legacy_lock_mode(path: &Path) -> Result<crate::LockMode> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let raw: Vec<u8> = conn.query_row(
        "SELECT value FROM vault_metadata WHERE key = 'lock_mode'",
        [],
        |row| row.get(0),
    )?;
    crate::LockMode::parse(
        std::str::from_utf8(&raw).map_err(|_| StoreError::InvalidMetadata("lock_mode utf8"))?,
    )
}

/// Removes a temporary copy and its SQLite sidecars.
fn remove_temp_copy(copy: &Path) {
    let _ = std::fs::remove_file(copy);
    for suffix in crate::legacy::connection::VAULT_SIDECAR_SUFFIXES {
        let _ = std::fs::remove_file(crate::legacy::connection::vault_sidecar_path(copy, suffix));
    }
}
