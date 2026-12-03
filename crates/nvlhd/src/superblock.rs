//! The two plaintext superblock slots (`docs/format.md` §2): everything needed
//! before unlock (including `app_id` and up to 16 typed key slots), the map of
//! the embedded index's extents, and the optional embedded WAL extent.
//!
//! Byte layout of a slot (little-endian, one 4 KiB page each):
//!
//! ```text
//!    0  magic            [8]   "NVLHD\r\n\x1a"
//!    8  format_version   u32
//!   12  superblock_len   u32   bytes covered, crc included (3784)
//!   16  required         u64
//!   24  compat           u64
//!   32  container_uuid   [16]
//!   48  app_id           [16]  authenticated application identifier (0 = generic)
//!   64  generation       u64
//!   72  key_epoch        u32
//!   76  clean            u8
//!   77  key_mode         u8    0 open, 1 locked
//!   78  key_slot_count   u8    1 for open; 1..=16 for locked
//!   79  reserved         u8
//!   80  next_slot_id     u32   monotonic next SlotId
//!   84  wal_pages        u32   embedded WAL page count (0 if none)
//!   88  wal_start        u64   embedded WAL start page (0 if none)
//!   96  key_slots        [RawKeySlot; 16]   (16 * 132 = 2112 bytes)
//! 2208  toc_count        u32
//! 2212  toc_map          [(u64 start, u32 count); 128] (1536 bytes)
//! 3748  auth             [32]  HMAC-SHA256 over 0..3748
//! 3780  crc32c           u32   over 0..3780
//! ```

use std::mem::{offset_of, size_of};
use std::num::NonZeroU32;

use hmac::{Hmac, Mac};
use sha2::Sha256;
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout, Unaligned, transmute};
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::page_crypto::{KEY_LEN, PAGE_SIZE, hkdf, open_blob, seal_blob};
use crate::pages::PageSpan;

pub const MAGIC: [u8; 8] = *b"NVLHD\r\n\x1a";
pub const FORMAT_VERSION: u32 = 1;
pub const MAX_TOC_EXTENTS: usize = 128;
pub const MAX_KEY_SLOTS: usize = 16;
pub const APP_ID_LEN: usize = 16;
pub const SLOT_TAG_LEN: usize = 16;
pub const MAX_CUSTOM_META_LEN: usize = 48;
/// The container is still being written by a conversion.
pub const FEATURE_INCOMPLETE: u64 = 1;
const KNOWN_REQUIRED: u64 = FEATURE_INCOMPLETE;

const WRAPPED_LEN: usize = 60;
pub const SALT_LEN: usize = 16;
const PARAMS_LEN: usize = 64;

/// Encodes an application identifier string (at most 16 UTF-8 bytes) into a
/// NUL-padded `[u8; 16]` suitable for [`crate::CreateOptions::app_id`] and
/// [`crate::OpenOptions::expected_app_id`].
pub fn app_id_from_str(name: &str) -> Result<[u8; APP_ID_LEN]> {
    fixed_tag(name, "app_id exceeds 16 bytes")
}

/// Encodes a key-slot tag (at most 16 UTF-8 bytes, e.g. `"fido2-hmac-v1"` or
/// `"recovery-key"`) into a NUL-padded `[u8; 16]`.
pub fn slot_tag_from_str(name: &str) -> Result<[u8; SLOT_TAG_LEN]> {
    fixed_tag(name, "slot tag exceeds 16 bytes")
}

fn fixed_tag(name: &str, err: &'static str) -> Result<[u8; 16]> {
    let bytes = name.as_bytes();
    if bytes.len() > 16 {
        return Err(Error::Invalid(err));
    }
    let mut out = [0_u8; 16];
    out[..bytes.len()].copy_from_slice(bytes);
    Ok(out)
}

/// Stable, non-zero identifier for a key slot inside a container.
/// Deleting one slot never shifts another slot's [`SlotId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotId(NonZeroU32);

impl SlotId {
    pub fn new(raw: u32) -> Option<Self> {
        NonZeroU32::new(raw).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// Public, non-secret description of one key slot, readable via
/// [`crate::Container::peek`] before unlocking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotInfo {
    pub id: SlotId,
    pub kind: SlotKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotKind {
    Open,
    Password {
        kdf: KdfParams,
    },
    RawKey {
        tag: [u8; SLOT_TAG_LEN],
    },
    Custom {
        tag: [u8; SLOT_TAG_LEN],
        metadata: Vec<u8>,
    },
}

/// Borrowed descriptor passed to [`crate::Unlock::Custom`] resolvers so apps
/// can derive or unwrap the 32-byte KEK using external auth (FIDO2/YubiKey,
/// Touch ID, Windows Hello, KMS, X25519, etc.).
#[derive(Debug, Clone, Copy)]
pub struct CustomSlotRef<'a> {
    pub id: SlotId,
    pub tag: &'a [u8; SLOT_TAG_LEN],
    pub metadata: &'a [u8],
}

/// One `toc_map` entry: `page_count` index pages from `start_page`.
#[derive(Clone, Copy, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawTocEntry {
    start_page: U64,
    page_count: U32,
}

/// One 132-byte on-disk key slot.
#[derive(Clone, Copy, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawKeySlot {
    slot_id: U32,
    kind: u8,
    meta_len: u8,
    reserved: [u8; 2],
    wrapped: [u8; WRAPPED_LEN],
    params: [u8; PARAMS_LEN],
}

#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawPasswordParams {
    memory_cost_kib: U32,
    time_cost: U32,
    parallelism: U32,
    salt: [u8; SALT_LEN],
    reserved: [u8; PARAMS_LEN - 12 - SALT_LEN],
}

#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawCustomParams {
    tag: [u8; SLOT_TAG_LEN],
    metadata: [u8; MAX_CUSTOM_META_LEN],
}

const MODE_OPEN: u8 = 0;
const MODE_LOCKED: u8 = 1;

const SLOT_KIND_OPEN: u8 = 0;
const SLOT_KIND_PASSWORD: u8 = 1;
const SLOT_KIND_RAW_KEY: u8 = 2;
const SLOT_KIND_CUSTOM: u8 = 3;

/// A superblock slot as stored, in the layout of the table above.
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawSuperblock {
    magic: [u8; 8],
    format_version: U32,
    superblock_len: U32,
    required_features: U64,
    compat_features: U64,
    container_uuid: [u8; 16],
    app_id: [u8; APP_ID_LEN],
    generation: U64,
    key_epoch: U32,
    clean: u8,
    key_mode: u8,
    key_slot_count: u8,
    reserved: u8,
    next_slot_id: U32,
    wal_pages: U32,
    wal_start: U64,
    key_slots: [RawKeySlot; MAX_KEY_SLOTS],
    toc_count: U32,
    toc_map: [RawTocEntry; MAX_TOC_EXTENTS],
    auth: [u8; 32],
    crc32c: U32,
}

const AUTH_AT: usize = offset_of!(RawSuperblock, auth);
const CRC_AT: usize = offset_of!(RawSuperblock, crc32c);
pub(crate) const SUPERBLOCK_LEN: usize = size_of::<RawSuperblock>();

const _: () = {
    assert!(size_of::<RawTocEntry>() == 12);
    assert!(size_of::<RawKeySlot>() == 132);
    assert!(size_of::<RawPasswordParams>() == PARAMS_LEN);
    assert!(size_of::<RawCustomParams>() == PARAMS_LEN);
    assert!(offset_of!(RawSuperblock, required_features) == 16);
    assert!(offset_of!(RawSuperblock, container_uuid) == 32);
    assert!(offset_of!(RawSuperblock, app_id) == 48);
    assert!(offset_of!(RawSuperblock, generation) == 64);
    assert!(offset_of!(RawSuperblock, key_epoch) == 72);
    assert!(offset_of!(RawSuperblock, clean) == 76);
    assert!(offset_of!(RawSuperblock, key_mode) == 77);
    assert!(offset_of!(RawSuperblock, key_slot_count) == 78);
    assert!(offset_of!(RawSuperblock, next_slot_id) == 80);
    assert!(offset_of!(RawSuperblock, wal_pages) == 84);
    assert!(offset_of!(RawSuperblock, wal_start) == 88);
    assert!(offset_of!(RawSuperblock, key_slots) == 96);
    assert!(offset_of!(RawSuperblock, toc_count) == 2208);
    assert!(offset_of!(RawSuperblock, toc_map) == 2212);
    assert!(AUTH_AT == 3748);
    assert!(CRC_AT == 3780);
    assert!(SUPERBLOCK_LEN == 3784);
    assert!(SUPERBLOCK_LEN <= PAGE_SIZE);
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_cost_kib: u32,
    pub time_cost: u32,
    pub parallelism: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            memory_cost_kib: 64 * 1024,
            time_cost: 3,
            parallelism: 1,
        }
    }
}

#[derive(Clone)]
pub(crate) struct LockedSlot {
    pub id: SlotId,
    pub wrapped: [u8; WRAPPED_LEN],
    pub detail: LockedSlotDetail,
}

#[derive(Clone)]
pub(crate) enum LockedSlotDetail {
    Password {
        kdf: KdfParams,
        salt: [u8; SALT_LEN],
    },
    RawKey {
        tag: [u8; SLOT_TAG_LEN],
    },
    Custom {
        tag: [u8; SLOT_TAG_LEN],
        metadata: [u8; MAX_CUSTOM_META_LEN],
        meta_len: u8,
    },
}

impl std::fmt::Debug for LockedSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            LockedSlotDetail::Password { kdf, .. } => {
                write!(f, "LockedSlot(#{}, Password({kdf:?}))", self.id.get())
            }
            LockedSlotDetail::RawKey { tag } => {
                write!(f, "LockedSlot(#{}, RawKey({tag:?}))", self.id.get())
            }
            LockedSlotDetail::Custom { tag, meta_len, .. } => {
                write!(
                    f,
                    "LockedSlot(#{}, Custom(tag={tag:?}, meta_len={meta_len}))",
                    self.id.get()
                )
            }
        }
    }
}

impl LockedSlot {
    fn unwrap_with_kek(&self, kek: &[u8; KEY_LEN]) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        let plain = Zeroizing::new(open_blob(kek, &self.wrapped)?);
        let key: [u8; KEY_LEN] = plain.as_slice().try_into().map_err(|_| Error::Crypto)?;
        Ok(Zeroizing::new(key))
    }

    fn info(&self) -> SlotInfo {
        let kind = match &self.detail {
            LockedSlotDetail::Password { kdf, .. } => SlotKind::Password { kdf: *kdf },
            LockedSlotDetail::RawKey { tag } => SlotKind::RawKey { tag: *tag },
            LockedSlotDetail::Custom {
                tag,
                metadata,
                meta_len,
            } => SlotKind::Custom {
                tag: *tag,
                metadata: metadata[..*meta_len as usize].to_vec(),
            },
        };
        SlotInfo { id: self.id, kind }
    }
}

/// All key slots of a container: either unwrapped (`Open`) or 1..=[`MAX_KEY_SLOTS`]
/// mixed locked slots (`Password`, `RawKey`, `Custom`) all wrapping the same
/// vault key. Mixing open and locked slots or having zero slots is unrepresentable.
#[derive(Debug, Clone)]
pub(crate) enum KeySlots {
    Open {
        id: SlotId,
        vault_key: Zeroizing<[u8; KEY_LEN]>,
    },
    Locked {
        next_id: u32,
        /// Non-empty (1..=[`MAX_KEY_SLOTS`]).
        slots: Vec<LockedSlot>,
    },
}

impl KeySlots {
    pub(crate) fn from_single(slot: KeySlot) -> Self {
        let first_id = SlotId::new(1).unwrap();
        match slot {
            KeySlot::Open { vault_key } => Self::Open {
                id: first_id,
                vault_key,
            },
            KeySlot::Password { kdf, salt, wrapped } => Self::Locked {
                next_id: 2,
                slots: vec![LockedSlot {
                    id: first_id,
                    wrapped,
                    detail: LockedSlotDetail::Password { kdf, salt },
                }],
            },
            KeySlot::RawKey { tag, wrapped } => Self::Locked {
                next_id: 2,
                slots: vec![LockedSlot {
                    id: first_id,
                    wrapped,
                    detail: LockedSlotDetail::RawKey { tag },
                }],
            },
            KeySlot::Custom {
                tag,
                metadata,
                meta_len,
                wrapped,
            } => Self::Locked {
                next_id: 2,
                slots: vec![LockedSlot {
                    id: first_id,
                    wrapped,
                    detail: LockedSlotDetail::Custom {
                        tag,
                        metadata,
                        meta_len,
                    },
                }],
            },
        }
    }

    pub(crate) fn is_locked(&self) -> bool {
        matches!(self, Self::Locked { .. })
    }

    pub(crate) fn primary_kdf(&self) -> Option<KdfParams> {
        let Self::Locked { slots, .. } = self else {
            return None;
        };
        slots.iter().find_map(|s| match s.detail {
            LockedSlotDetail::Password { kdf, .. } => Some(kdf),
            _ => None,
        })
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Open { .. } => 1,
            Self::Locked { slots, .. } => slots.len(),
        }
    }

    pub(crate) fn infos(&self) -> Vec<SlotInfo> {
        match self {
            Self::Open { id, .. } => vec![SlotInfo {
                id: *id,
                kind: SlotKind::Open,
            }],
            Self::Locked { slots, .. } => slots.iter().map(LockedSlot::info).collect(),
        }
    }

    pub(crate) fn unlock(&self, unlock: crate::container::Unlock<'_>) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        use crate::container::Unlock;
        match (self, unlock) {
            (Self::Open { vault_key, .. }, Unlock::Open) => Ok(vault_key.clone()),
            (Self::Open { .. }, _) => Err(Error::PasswordNotExpected),
            (Self::Locked { .. }, Unlock::Open) => Err(Error::MissingPassword),
            (Self::Locked { slots, .. }, Unlock::Password(password)) => {
                for slot in slots {
                    if let LockedSlotDetail::Password { kdf, salt } = slot.detail {
                        let kek = derive_kek(password, &salt, kdf)?;
                        if let Ok(key) = slot.unwrap_with_kek(&kek) {
                            return Ok(key);
                        }
                    }
                }
                Err(Error::Crypto)
            }
            (Self::Locked { slots, .. }, Unlock::RawKey(kek)) => {
                for slot in slots {
                    if matches!(slot.detail, LockedSlotDetail::RawKey { .. })
                        && let Ok(key) = slot.unwrap_with_kek(kek)
                    {
                        return Ok(key);
                    }
                }
                Err(Error::Crypto)
            }
            (Self::Locked { slots, .. }, Unlock::Custom { slot_id, resolve }) => {
                for slot in slots {
                    if let Some(wanted) = slot_id
                        && slot.id != wanted
                    {
                        continue;
                    }
                    if let LockedSlotDetail::Custom {
                        ref tag,
                        ref metadata,
                        meta_len,
                    } = slot.detail
                    {
                        let info = CustomSlotRef {
                            id: slot.id,
                            tag,
                            metadata: &metadata[..meta_len as usize],
                        };
                        if let Some(kek) = resolve(&info)?
                            && let Ok(key) = slot.unwrap_with_kek(&kek)
                        {
                            return Ok(key);
                        }
                    }
                }
                Err(Error::Crypto)
            }
        }
    }

    fn alloc_slot(&mut self, wrapped: [u8; WRAPPED_LEN], detail: LockedSlotDetail) -> Result<SlotId> {
        let Self::Locked { next_id, slots } = self else {
            return Err(Error::Invalid(
                "cannot add a key slot to an open container",
            ));
        };
        if slots.len() >= MAX_KEY_SLOTS {
            return Err(Error::Invalid("all key slots are in use"));
        }
        let id = SlotId::new(*next_id).ok_or(Error::Unsupported("key slot id exhausted"))?;
        *next_id = next_id
            .checked_add(1)
            .ok_or(Error::Unsupported("key slot id exhausted"))?;
        slots.push(LockedSlot {
            id,
            wrapped,
            detail,
        });
        Ok(id)
    }

    pub(crate) fn add_password(
        &mut self,
        vault_key: &[u8; KEY_LEN],
        password: &str,
        kdf: KdfParams,
    ) -> Result<SlotId> {
        let salt: [u8; SALT_LEN] = rand::random();
        let kek = derive_kek(password, &salt, kdf)?;
        let wrapped = wrap_with_kek(&kek, vault_key)?;
        self.alloc_slot(wrapped, LockedSlotDetail::Password { kdf, salt })
    }

    pub(crate) fn add_raw_key(
        &mut self,
        vault_key: &[u8; KEY_LEN],
        kek: &[u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
    ) -> Result<SlotId> {
        let wrapped = wrap_with_kek(kek, vault_key)?;
        self.alloc_slot(wrapped, LockedSlotDetail::RawKey { tag })
    }

    pub(crate) fn add_custom(
        &mut self,
        vault_key: &[u8; KEY_LEN],
        kek: &[u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
        meta: &[u8],
    ) -> Result<SlotId> {
        let (metadata, meta_len) = pack_custom_meta(meta)?;
        let wrapped = wrap_with_kek(kek, vault_key)?;
        self.alloc_slot(
            wrapped,
            LockedSlotDetail::Custom {
                tag,
                metadata,
                meta_len,
            },
        )
    }

    pub(crate) fn remove(&mut self, id: SlotId) -> Result<()> {
        let Self::Locked { slots, .. } = self else {
            return Err(Error::Invalid(
                "cannot remove a key slot from an open container",
            ));
        };
        if slots.len() <= 1 {
            return Err(Error::Invalid("cannot remove the last key slot"));
        }
        let pos = slots
            .iter()
            .position(|s| s.id == id)
            .ok_or(Error::NotFound("key slot"))?;
        slots.remove(pos);
        Ok(())
    }
}

fn wrap_with_kek(kek: &[u8; KEY_LEN], vault_key: &[u8; KEY_LEN]) -> Result<[u8; WRAPPED_LEN]> {
    seal_blob(kek, vault_key)?
        .try_into()
        .map_err(|_| Error::Crypto)
}

fn pack_custom_meta(meta: &[u8]) -> Result<([u8; MAX_CUSTOM_META_LEN], u8)> {
    if meta.len() > MAX_CUSTOM_META_LEN {
        return Err(Error::Invalid("custom key slot metadata exceeds 48 bytes"));
    }
    let mut buf = [0_u8; MAX_CUSTOM_META_LEN];
    buf[..meta.len()].copy_from_slice(meta);
    Ok((buf, meta.len() as u8))
}

#[derive(Clone)]
pub enum KeySlot {
    /// No password: the vault key is stored unwrapped in the superblock, so
    /// anyone with the file can read the container (`docs/format.md` §6).
    Open { vault_key: Zeroizing<[u8; KEY_LEN]> },
    /// The vault key wrapped under an Argon2id key-encryption key.
    Password {
        kdf: KdfParams,
        salt: [u8; SALT_LEN],
        wrapped: [u8; WRAPPED_LEN],
    },
    /// The vault key wrapped directly under a caller-supplied 32-byte KEK
    /// (recovery key, OS keychain, DPAPI, etc.).
    RawKey {
        tag: [u8; SLOT_TAG_LEN],
        wrapped: [u8; WRAPPED_LEN],
    },
    /// The vault key wrapped under a 32-byte KEK derived by custom external
    /// authentication (FIDO2/YubiKey, Touch ID, Windows Hello, KMS, X25519).
    Custom {
        tag: [u8; SLOT_TAG_LEN],
        metadata: [u8; MAX_CUSTOM_META_LEN],
        meta_len: u8,
        wrapped: [u8; WRAPPED_LEN],
    },
}

impl std::fmt::Debug for KeySlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open { .. } => f.write_str("Open"),
            Self::Password { kdf, .. } => write!(f, "Password({kdf:?})"),
            Self::RawKey { tag, .. } => write!(f, "RawKey({tag:?})"),
            Self::Custom { tag, meta_len, .. } => {
                write!(f, "Custom(tag={tag:?}, meta_len={meta_len})")
            }
        }
    }
}

impl KeySlot {
    pub fn is_password(&self) -> bool {
        !matches!(self, Self::Open { .. })
    }

    /// A password slot for `vault_key`, with a fresh salt.
    pub fn wrap(vault_key: &[u8; KEY_LEN], password: &str, kdf: KdfParams) -> Result<Self> {
        let salt: [u8; SALT_LEN] = rand::random();
        let kek = derive_kek(password, &salt, kdf)?;
        let wrapped = wrap_with_kek(&kek, vault_key)?;
        Ok(Self::Password { kdf, salt, wrapped })
    }

    /// A direct 32-byte KEK slot (no Argon2id).
    pub fn wrap_raw_key(
        vault_key: &[u8; KEY_LEN],
        kek: &[u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
    ) -> Result<Self> {
        Ok(Self::RawKey {
            tag,
            wrapped: wrap_with_kek(kek, vault_key)?,
        })
    }

    /// A custom-auth slot wrapping `vault_key` under `kek` with caller tag &
    /// up to 48 bytes of public metadata (salt, FIDO2 credential ID, pubkey, etc.).
    pub fn wrap_custom(
        vault_key: &[u8; KEY_LEN],
        kek: &[u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
        meta: &[u8],
    ) -> Result<Self> {
        let (metadata, meta_len) = pack_custom_meta(meta)?;
        Ok(Self::Custom {
            tag,
            metadata,
            meta_len,
            wrapped: wrap_with_kek(kek, vault_key)?,
        })
    }

    /// A password slot from a vault key another store already wrapped: its
    /// Argon2id parameters, salt and wrapped key, which must use the same
    /// layout (`nonce (12) || ciphertext (32) || tag (16)`, `docs/format.md` §2.2).
    pub fn from_wrapped(kdf: KdfParams, salt: [u8; SALT_LEN], wrapped: &[u8]) -> Result<Self> {
        Ok(Self::Password {
            kdf,
            salt,
            wrapped: wrapped
                .try_into()
                .map_err(|_| Error::Invalid("wrapped key length"))?,
        })
    }

    pub fn unlock(&self, password: Option<&str>) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        let slots = KeySlots::from_single(self.clone());
        slots.unlock(crate::container::Unlock::from_option(password))
    }
}

pub fn derive_kek(
    password: &str,
    salt: &[u8; SALT_LEN],
    kdf: KdfParams,
) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(
        kdf.memory_cost_kib,
        kdf.time_cost,
        kdf.parallelism,
        Some(KEY_LEN),
    )
    .map_err(|_| Error::Invalid("kdf parameters"))?;
    let mut out = Zeroizing::new([0_u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, out.as_mut())
        .map_err(|_| Error::Crypto)?;
    Ok(out)
}

/// The index's extents in logical order, `(start_page, page_count)`: at
/// most [`MAX_TOC_EXTENTS`], which is all a superblock slot holds. Keeps
/// each extent's logical end, so finding a page is a binary search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TocMap {
    extents: Vec<(u64, u32)>,
    /// Logical page after extent `i`: a running sum of the counts.
    ends: Vec<u64>,
}

impl TocMap {
    pub(crate) fn new(extents: Vec<(u64, u32)>) -> Result<Self> {
        if extents.len() > MAX_TOC_EXTENTS {
            return Err(Error::Invalid("too many index extents"));
        }
        let ends = extents
            .iter()
            .scan(0_u64, |end, (_, count)| {
                *end += u64::from(*count);
                Some(*end)
            })
            .collect();
        Ok(Self { extents, ends })
    }

    pub(crate) fn extents(&self) -> &[(u64, u32)] {
        &self.extents
    }

    pub(crate) fn capacity_pages(&self) -> u64 {
        self.ends.last().copied().unwrap_or(0)
    }

    /// The first page after every extent.
    pub(crate) fn end_page(&self) -> u64 {
        self.extents
            .iter()
            .map(|(start, count)| start + u64::from(*count))
            .max()
            .unwrap_or(0)
    }

    /// Where logical index page `logical` lives.
    pub(crate) fn physical(&self, logical: u64) -> Option<u64> {
        let index = self.ends.partition_point(|end| *end <= logical);
        let (start, count) = self.extents.get(index)?;
        let base = self.ends[index] - u64::from(*count);
        Some(start + (logical - base))
    }

    /// Physical page of `logical` and how many contiguous pages follow in the
    /// same extent (including `logical` itself).
    pub(crate) fn physical_run(&self, logical: u64) -> Option<(u64, u64)> {
        let index = self.ends.partition_point(|end| *end <= logical);
        let (start, count) = self.extents.get(index)?;
        let end = self.ends[index];
        let base = end - u64::from(*count);
        Some((start + (logical - base), end - logical))
    }

    /// Appends `pages` pages at `start`, extending the last extent when
    /// they follow it.
    pub(crate) fn grow(&self, start: u64, pages: u32) -> Result<Self> {
        let mut extents = self.extents.clone();
        let full = extents.len() >= MAX_TOC_EXTENTS;
        match extents.last_mut() {
            Some((last_start, last_count))
                if *last_start + u64::from(*last_count) == start
                    && last_count.checked_add(pages).is_some() =>
            {
                *last_count += pages;
            }
            _ if full => return Err(Error::Unsupported("index extent map is full")),
            _ => extents.push((start, pages)),
        }
        Self::new(extents)
    }

    /// The same map with extent `index` moved to `start`, or `None` if
    /// `index` is out of bounds.
    pub(crate) fn moved(&self, index: usize, start: u64) -> Option<Self> {
        let mut map = self.clone();
        map.extents.get_mut(index)?.0 = start;
        Some(map)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Superblock {
    pub required_features: u64,
    pub compat_features: u64,
    pub container_uuid: [u8; 16],
    pub app_id: [u8; APP_ID_LEN],
    pub generation: u64,
    pub key_epoch: u32,
    pub clean: bool,
    pub key_slots: KeySlots,
    /// Optional embedded WAL extent inside the container file itself.
    pub wal_extent: Option<PageSpan>,
    pub(crate) toc_map: TocMap,
}

impl Superblock {
    /// Serializes the slot, authenticated under `vault_key`.
    pub(crate) fn encode(&self, vault_key: &[u8; KEY_LEN]) -> Result<Vec<u8>> {
        let mut raw = RawSuperblock::new_zeroed();
        raw.magic = MAGIC;
        raw.format_version = FORMAT_VERSION.into();
        raw.superblock_len = (SUPERBLOCK_LEN as u32).into();
        raw.required_features = self.required_features.into();
        raw.compat_features = self.compat_features.into();
        raw.container_uuid = self.container_uuid;
        raw.app_id = self.app_id;
        raw.generation = self.generation.into();
        raw.key_epoch = self.key_epoch.into();
        raw.clean = u8::from(self.clean);
        if let Some(wal) = self.wal_extent {
            raw.wal_start = wal.start().into();
            raw.wal_pages = u32::try_from(wal.count())
                .map_err(|_| Error::Invalid("wal extent too large"))?
                .into();
        }
        match &self.key_slots {
            KeySlots::Open { id, vault_key } => {
                raw.key_mode = MODE_OPEN;
                raw.key_slot_count = 1;
                raw.next_slot_id = id.get().saturating_add(1).into();
                raw.key_slots[0].slot_id = id.get().into();
                raw.key_slots[0].kind = SLOT_KIND_OPEN;
                raw.key_slots[0].wrapped[..KEY_LEN].copy_from_slice(vault_key.as_ref());
            }
            KeySlots::Locked { next_id, slots } => {
                raw.key_mode = MODE_LOCKED;
                raw.key_slot_count = slots.len() as u8;
                raw.next_slot_id = (*next_id).into();
                for (dst, src) in raw.key_slots.iter_mut().zip(slots) {
                    dst.slot_id = src.id.get().into();
                    dst.wrapped = src.wrapped;
                    match &src.detail {
                        LockedSlotDetail::Password { kdf, salt } => {
                            dst.kind = SLOT_KIND_PASSWORD;
                            let mut p = RawPasswordParams::new_zeroed();
                            p.memory_cost_kib = kdf.memory_cost_kib.into();
                            p.time_cost = kdf.time_cost.into();
                            p.parallelism = kdf.parallelism.into();
                            p.salt = *salt;
                            dst.params = transmute!(p);
                        }
                        LockedSlotDetail::RawKey { tag } => {
                            dst.kind = SLOT_KIND_RAW_KEY;
                            let mut p = RawCustomParams::new_zeroed();
                            p.tag = *tag;
                            dst.params = transmute!(p);
                        }
                        LockedSlotDetail::Custom {
                            tag,
                            metadata,
                            meta_len,
                        } => {
                            dst.kind = SLOT_KIND_CUSTOM;
                            dst.meta_len = *meta_len;
                            let p = RawCustomParams {
                                tag: *tag,
                                metadata: *metadata,
                            };
                            dst.params = transmute!(p);
                        }
                    }
                }
            }
        }
        raw.toc_count = (self.toc_map.extents().len() as u32).into();
        for (entry, (start, count)) in raw.toc_map.iter_mut().zip(self.toc_map.extents()) {
            entry.start_page = (*start).into();
            entry.page_count = (*count).into();
        }
        raw.auth = auth_tag(vault_key, &raw.as_bytes()[..AUTH_AT])?;
        raw.crc32c = crc32c(&raw.as_bytes()[..CRC_AT]).into();
        let mut out = vec![0_u8; PAGE_SIZE];
        out[..SUPERBLOCK_LEN].copy_from_slice(raw.as_bytes());
        Ok(out)
    }

    /// Parses a slot and checks its crc. Authentication needs the vault key
    /// and happens later, in [`Self::verify`].
    pub(crate) fn decode(raw: &[u8]) -> Result<Self> {
        let Ok((sb, _)) = RawSuperblock::ref_from_prefix(raw) else {
            return Err(Error::NotContainer);
        };
        if sb.magic != MAGIC {
            return Err(Error::NotContainer);
        }
        if sb.format_version.get() != FORMAT_VERSION {
            return Err(Error::Unsupported("format version"));
        }
        if sb.superblock_len.get() as usize != SUPERBLOCK_LEN {
            return Err(Error::corrupt("superblock length"));
        }
        if crc32c(&raw[..CRC_AT]) != sb.crc32c.get() {
            return Err(Error::corrupt("superblock checksum"));
        }
        let required_features = sb.required_features.get();
        if required_features & !KNOWN_REQUIRED != 0 {
            return Err(Error::Unsupported("required feature"));
        }
        let slot_count = sb.key_slot_count as usize;
        let key_slots = match sb.key_mode {
            MODE_OPEN => {
                if slot_count != 1 || sb.key_slots[0].kind != SLOT_KIND_OPEN {
                    return Err(Error::corrupt("open key slot"));
                }
                let id = SlotId::new(sb.key_slots[0].slot_id.get())
                    .ok_or_else(|| Error::corrupt("zero slot id"))?;
                let key: [u8; KEY_LEN] = sb.key_slots[0].wrapped[..KEY_LEN].try_into().unwrap();
                KeySlots::Open {
                    id,
                    vault_key: Zeroizing::new(key),
                }
            }
            MODE_LOCKED => {
                if slot_count == 0 || slot_count > MAX_KEY_SLOTS {
                    return Err(Error::corrupt("locked key slot count"));
                }
                let mut slots = Vec::with_capacity(slot_count);
                let mut max_id = 0_u32;
                for raw_slot in &sb.key_slots[..slot_count] {
                    let id = SlotId::new(raw_slot.slot_id.get())
                        .ok_or_else(|| Error::corrupt("zero slot id"))?;
                    max_id = max_id.max(id.get());
                    let detail = match raw_slot.kind {
                        SLOT_KIND_PASSWORD => {
                            let p: RawPasswordParams = transmute!(raw_slot.params);
                            LockedSlotDetail::Password {
                                kdf: KdfParams {
                                    memory_cost_kib: p.memory_cost_kib.get(),
                                    time_cost: p.time_cost.get(),
                                    parallelism: p.parallelism.get(),
                                },
                                salt: p.salt,
                            }
                        }
                        SLOT_KIND_RAW_KEY => {
                            let p: RawCustomParams = transmute!(raw_slot.params);
                            LockedSlotDetail::RawKey { tag: p.tag }
                        }
                        SLOT_KIND_CUSTOM => {
                            if raw_slot.meta_len as usize > MAX_CUSTOM_META_LEN {
                                return Err(Error::corrupt("custom key slot metadata length"));
                            }
                            let p: RawCustomParams = transmute!(raw_slot.params);
                            LockedSlotDetail::Custom {
                                tag: p.tag,
                                metadata: p.metadata,
                                meta_len: raw_slot.meta_len,
                            }
                        }
                        _ => return Err(Error::Unsupported("key slot kind")),
                    };
                    slots.push(LockedSlot {
                        id,
                        wrapped: raw_slot.wrapped,
                        detail,
                    });
                }
                let next_id = sb.next_slot_id.get().max(max_id.saturating_add(1));
                KeySlots::Locked { next_id, slots }
            }
            _ => return Err(Error::Unsupported("key mode")),
        };
        let wal_extent = PageSpan::new(sb.wal_start.get(), u64::from(sb.wal_pages.get()));
        let toc_count = sb.toc_count.get() as usize;
        if toc_count > MAX_TOC_EXTENTS {
            return Err(Error::corrupt("index extent count"));
        }
        let toc_map = TocMap::new(
            sb.toc_map[..toc_count]
                .iter()
                .map(|entry| (entry.start_page.get(), entry.page_count.get()))
                .collect(),
        )?;
        Ok(Self {
            required_features,
            compat_features: sb.compat_features.get(),
            container_uuid: sb.container_uuid,
            app_id: sb.app_id,
            generation: sb.generation.get(),
            key_epoch: sb.key_epoch.get(),
            clean: sb.clean != 0,
            key_slots,
            wal_extent,
            toc_map,
        })
    }

    /// Checks the slot's HMAC under the unlocked vault key.
    pub(crate) fn verify(raw: &[u8], vault_key: &[u8; KEY_LEN]) -> Result<()> {
        let mut mac = superblock_mac(vault_key)?;
        mac.update(&raw[..AUTH_AT]);
        mac.verify_slice(&raw[AUTH_AT..CRC_AT])
            .map_err(|_| Error::corrupt("superblock authentication"))
    }
}

type HmacSha256 = Hmac<Sha256>;

fn superblock_mac(vault_key: &[u8; KEY_LEN]) -> Result<HmacSha256> {
    let mut key = Zeroizing::new([0_u8; 32]);
    hkdf(vault_key, b"nvlhd-superblock", key.as_mut())?;
    HmacSha256::new_from_slice(key.as_ref()).map_err(|_| Error::Crypto)
}

fn auth_tag(vault_key: &[u8; KEY_LEN], bytes: &[u8]) -> Result<[u8; 32]> {
    let mut mac = superblock_mac(vault_key)?;
    mac.update(bytes);
    Ok(mac.finalize().into_bytes().into())
}

/// CRC-32C (Castagnoli), bitwise-table implementation.
pub(crate) fn crc32c(bytes: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [0_u32; 256];
        for (index, entry) in table.iter_mut().enumerate() {
            let mut crc = index as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0x82F6_3B78
                } else {
                    crc >> 1
                };
            }
            *entry = crc;
        }
        table
    });
    let mut crc = !0_u32;
    for byte in bytes {
        crc = table[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::Unlock;

    #[test]
    fn crc32c_known_value() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn encode_decode_verify_mixed_slots_and_app_id() {
        let key = [4_u8; 32];
        let kdf = KdfParams {
            memory_cost_kib: 64,
            time_cost: 1,
            parallelism: 1,
        };
        let raw_kek = [0xAA_u8; KEY_LEN];
        let custom_kek = [0xBB_u8; KEY_LEN];
        let mut slots = KeySlots::from_single(KeySlot::wrap(&key, "pw1", kdf).unwrap());
        let raw_id = slots
            .add_raw_key(&key, &raw_kek, slot_tag_from_str("recovery").unwrap())
            .unwrap();
        let custom_id = slots
            .add_custom(
                &key,
                &custom_kek,
                slot_tag_from_str("fido2-hmac").unwrap(),
                b"cred-1234",
            )
            .unwrap();
        assert_eq!(raw_id.get(), 2);
        assert_eq!(custom_id.get(), 3);

        let app_id = app_id_from_str("MYAPP-V1").unwrap();
        let block = Superblock {
            required_features: FEATURE_INCOMPLETE,
            compat_features: 0,
            container_uuid: [1; 16],
            app_id,
            generation: 9,
            key_epoch: 3,
            clean: true,
            key_slots: slots,
            wal_extent: PageSpan::new(1024, 512),
            toc_map: TocMap::new(vec![(16, 256), (900, 32)]).unwrap(),
        };
        let raw = block.encode(&key).unwrap();
        assert_eq!(raw.len(), PAGE_SIZE);
        let back = Superblock::decode(&raw).unwrap();
        Superblock::verify(&raw, &key).unwrap();
        assert_eq!(back.app_id, app_id);
        assert_eq!(back.toc_map, block.toc_map);
        assert_eq!(back.wal_extent, PageSpan::new(1024, 512));
        assert_eq!(back.key_slots.len(), 3);
        assert_eq!(*back.key_slots.unlock(Unlock::Password("pw1")).unwrap(), key);
        assert_eq!(*back.key_slots.unlock(Unlock::RawKey(&raw_kek)).unwrap(), key);
        let unlocked = back
            .key_slots
            .unlock(Unlock::Custom {
                slot_id: Some(custom_id),
                resolve: &|info| {
                    assert_eq!(info.metadata, b"cred-1234");
                    Ok(Some(Zeroizing::new(custom_kek)))
                },
            })
            .unwrap();
        assert_eq!(*unlocked, key);

        // Removing slot 1 keeps slot 2 and slot 3 IDs stable; cannot remove last slot.
        let mut mut_slots = back.key_slots;
        mut_slots.remove(SlotId::new(1).unwrap()).unwrap();
        mut_slots.remove(raw_id).unwrap();
        assert!(mut_slots.remove(custom_id).is_err());

        // Tampering with app_id fails CRC and HMAC.
        let mut tampered = raw.clone();
        tampered[48] ^= 1;
        assert!(Superblock::decode(&tampered).is_err());
        let crc = crc32c(&tampered[..CRC_AT]);
        tampered[CRC_AT..SUPERBLOCK_LEN].copy_from_slice(&crc.to_le_bytes());
        assert!(Superblock::decode(&tampered).is_ok());
        assert!(Superblock::verify(&tampered, &key).is_err());
    }
}
