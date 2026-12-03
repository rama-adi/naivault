//! The two plaintext superblock slots (`docs/format.md` §2): everything needed before
//! unlock, and the map of the embedded index's extents.
//!
//! Byte layout of a slot (little-endian, one 4 KiB page each):
//!
//! ```text
//!    0  magic            [8]   "NVLHD\r\n\x1a"
//!    8  format_version   u32
//!   12  superblock_len   u32   bytes covered, crc included
//!   16  required         u64
//!   24  compat           u64
//!   32  container_uuid   [16]
//!   48  generation       u64
//!   56  key_epoch        u32
//!   60  clean            u8
//!   61  key_slot kind    u8    0 open, 1 password
//!   62  reserved         [2]
//!   64  key_slot         [96]
//!  160  toc_count        u32
//!  164  toc_map          [(u64 start, u32 count); 128]
//! 1700  auth             [32]  HMAC-SHA256 over 0..1700
//! 1732  crc32c           u32   over 0..1732
//! ```

use std::mem::{offset_of, size_of};

use hmac::{Hmac, Mac};
use sha2::Sha256;
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout, Unaligned, transmute};
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::page_crypto::{KEY_LEN, PAGE_SIZE, hkdf, open_blob, seal_blob};

pub const MAGIC: [u8; 8] = *b"NVLHD\r\n\x1a";
pub const FORMAT_VERSION: u32 = 1;
pub const MAX_TOC_EXTENTS: usize = 128;
/// The container is still being written by a conversion.
pub const FEATURE_INCOMPLETE: u64 = 1;
const KNOWN_REQUIRED: u64 = FEATURE_INCOMPLETE;

const WRAPPED_LEN: usize = 60;
pub const SALT_LEN: usize = 16;
const KEY_SLOT_LEN: usize = 96;

/// One `toc_map` entry: `page_count` index pages from `start_page`.
#[derive(Clone, Copy, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawTocEntry {
    start_page: U64,
    page_count: U32,
}

/// A superblock slot as stored, in the layout of the table above. Every
/// field is unaligned and little-endian, so any byte string of the right
/// length parses; validating it is [`Superblock::decode`]'s job.
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawSuperblock {
    magic: [u8; 8],
    format_version: U32,
    superblock_len: U32,
    required_features: U64,
    compat_features: U64,
    container_uuid: [u8; 16],
    generation: U64,
    key_epoch: U32,
    clean: u8,
    key_slot_kind: u8,
    reserved: [u8; 2],
    /// An [`RawOpenSlot`] or [`RawPasswordSlot`], by `key_slot_kind`.
    key_slot: [u8; KEY_SLOT_LEN],
    toc_count: U32,
    toc_map: [RawTocEntry; MAX_TOC_EXTENTS],
    auth: [u8; 32],
    crc32c: U32,
}

/// Key slot kind `0`.
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawOpenSlot {
    vault_key: [u8; KEY_LEN],
    reserved: [u8; KEY_SLOT_LEN - KEY_LEN],
}

/// Key slot kind `1`.
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawPasswordSlot {
    memory_cost_kib: U32,
    time_cost: U32,
    parallelism: U32,
    salt: [u8; SALT_LEN],
    wrapped: [u8; WRAPPED_LEN],
    reserved: [u8; 8],
}

const KIND_OPEN: u8 = 0;
const KIND_PASSWORD: u8 = 1;

const AUTH_AT: usize = offset_of!(RawSuperblock, auth);
const CRC_AT: usize = offset_of!(RawSuperblock, crc32c);
pub(crate) const SUPERBLOCK_LEN: usize = size_of::<RawSuperblock>();

// The layout is the on-disk format (`docs/format.md` §2.1).
const _: () = {
    assert!(size_of::<RawTocEntry>() == 12);
    assert!(offset_of!(RawSuperblock, required_features) == 16);
    assert!(offset_of!(RawSuperblock, container_uuid) == 32);
    assert!(offset_of!(RawSuperblock, generation) == 48);
    assert!(offset_of!(RawSuperblock, key_epoch) == 56);
    assert!(offset_of!(RawSuperblock, clean) == 60);
    assert!(offset_of!(RawSuperblock, key_slot_kind) == 61);
    assert!(offset_of!(RawSuperblock, key_slot) == 64);
    assert!(offset_of!(RawSuperblock, toc_count) == 160);
    assert!(offset_of!(RawSuperblock, toc_map) == 164);
    assert!(AUTH_AT == 1700);
    assert!(CRC_AT == 1732);
    assert!(SUPERBLOCK_LEN == 1736);
    assert!(size_of::<RawOpenSlot>() == KEY_SLOT_LEN);
    assert!(size_of::<RawPasswordSlot>() == KEY_SLOT_LEN);
    assert!(offset_of!(RawPasswordSlot, salt) == 12);
    assert!(offset_of!(RawPasswordSlot, wrapped) == 28);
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
}

impl std::fmt::Debug for KeySlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open { .. } => f.write_str("Open"),
            Self::Password { kdf, .. } => write!(f, "Password({kdf:?})"),
        }
    }
}

impl KeySlot {
    pub fn is_password(&self) -> bool {
        matches!(self, Self::Password { .. })
    }

    /// A password slot for `vault_key`, with a fresh salt.
    pub fn wrap(vault_key: &[u8; KEY_LEN], password: &str, kdf: KdfParams) -> Result<Self> {
        let salt: [u8; SALT_LEN] = rand::random();
        let kek = derive_kek(password, &salt, kdf)?;
        let wrapped = seal_blob(&kek, vault_key)?;
        Ok(Self::Password {
            kdf,
            salt,
            wrapped: wrapped.try_into().map_err(|_| Error::Crypto)?,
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
        match (self, password) {
            (Self::Open { .. }, Some(_)) => Err(Error::PasswordNotExpected),
            (Self::Open { vault_key }, None) => Ok(vault_key.clone()),
            (Self::Password { .. }, None) => Err(Error::MissingPassword),
            (Self::Password { kdf, salt, wrapped }, Some(password)) => {
                let kek = derive_kek(password, salt, *kdf)?;
                let plain = Zeroizing::new(open_blob(&kek, wrapped)?);
                let key: [u8; KEY_LEN] = plain.as_slice().try_into().map_err(|_| Error::Crypto)?;
                Ok(Zeroizing::new(key))
            }
        }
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
    pub generation: u64,
    pub key_epoch: u32,
    pub clean: bool,
    pub key_slot: KeySlot,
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
        raw.generation = self.generation.into();
        raw.key_epoch = self.key_epoch.into();
        raw.clean = u8::from(self.clean);
        (raw.key_slot_kind, raw.key_slot) = match &self.key_slot {
            KeySlot::Open { vault_key } => {
                let mut slot = RawOpenSlot::new_zeroed();
                slot.vault_key = **vault_key;
                (KIND_OPEN, transmute!(slot))
            }
            KeySlot::Password { kdf, salt, wrapped } => {
                let mut slot = RawPasswordSlot::new_zeroed();
                slot.memory_cost_kib = kdf.memory_cost_kib.into();
                slot.time_cost = kdf.time_cost.into();
                slot.parallelism = kdf.parallelism.into();
                slot.salt = *salt;
                slot.wrapped = *wrapped;
                (KIND_PASSWORD, transmute!(slot))
            }
        };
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
        let key_slot = match sb.key_slot_kind {
            KIND_OPEN => {
                let slot: RawOpenSlot = transmute!(sb.key_slot);
                KeySlot::Open {
                    vault_key: Zeroizing::new(slot.vault_key),
                }
            }
            KIND_PASSWORD => {
                let slot: RawPasswordSlot = transmute!(sb.key_slot);
                KeySlot::Password {
                    kdf: KdfParams {
                        memory_cost_kib: slot.memory_cost_kib.get(),
                        time_cost: slot.time_cost.get(),
                        parallelism: slot.parallelism.get(),
                    },
                    salt: slot.salt,
                    wrapped: slot.wrapped,
                }
            }
            _ => return Err(Error::Unsupported("key slot kind")),
        };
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
            generation: sb.generation.get(),
            key_epoch: sb.key_epoch.get(),
            clean: sb.clean != 0,
            key_slot,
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

    /// Fixed superblocks of both key slot kinds. Their encoding is the
    /// on-disk format: it must never change within format v1.
    fn golden_blocks() -> Vec<(Superblock, [u8; KEY_LEN])> {
        let key = [0x42_u8; KEY_LEN];
        let base = Superblock {
            required_features: FEATURE_INCOMPLETE,
            compat_features: 0,
            container_uuid: *b"0123456789abcdef",
            generation: 0x0102_0304_0506_0708,
            key_epoch: 0x0a0b_0c0d,
            clean: true,
            key_slot: KeySlot::Open {
                vault_key: Zeroizing::new(key),
            },
            toc_map: TocMap::new(vec![(16, 256), (0x1_0000_0000, 7), (900, u32::MAX)]).unwrap(),
        };
        let mut password = base.clone();
        password.clean = false;
        password.toc_map = TocMap::new(
            (0..MAX_TOC_EXTENTS as u64)
                .map(|i| (i * 3, i as u32))
                .collect(),
        )
        .unwrap();
        password.key_slot = KeySlot::Password {
            kdf: KdfParams {
                memory_cost_kib: 65536,
                time_cost: 3,
                parallelism: 4,
            },
            salt: [0x5a; SALT_LEN],
            wrapped: std::array::from_fn(|i| i as u8),
        };
        vec![(base, key), (password, key)]
    }

    #[test]
    fn encoding_matches_golden_bytes() {
        let expected = [GOLDEN_OPEN, GOLDEN_PASSWORD];
        for ((block, key), expected) in golden_blocks().into_iter().zip(expected) {
            let raw = block.encode(&key).unwrap();
            assert_eq!(raw.len(), PAGE_SIZE);
            let digest = crate::codec::sha256(&raw)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            assert_eq!(digest, expected);
            let back = Superblock::decode(&raw).unwrap();
            Superblock::verify(&raw, &key).unwrap();
            assert_eq!(back.encode(&key).unwrap(), raw);
        }
    }

    const GOLDEN_OPEN: &str = "e01b204cc647231be9eb63dfee06881304c4e7b755e929cab2e33c5d596b6e25";
    const GOLDEN_PASSWORD: &str =
        "9be501bb9ae3f2751e4cc6fc7f6d03f56d31001b19f2e35d41e78e73dc1ea1b5";

    #[test]
    fn crc32c_known_value() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn encode_decode_verify() {
        let key = [4_u8; 32];
        let block = Superblock {
            required_features: FEATURE_INCOMPLETE,
            compat_features: 0,
            container_uuid: [1; 16],
            generation: 9,
            key_epoch: 3,
            clean: true,
            key_slot: KeySlot::wrap(
                &key,
                "pw",
                KdfParams {
                    memory_cost_kib: 64,
                    time_cost: 1,
                    parallelism: 1,
                },
            )
            .unwrap(),
            toc_map: TocMap::new(vec![(16, 256), (900, 32)]).unwrap(),
        };
        let raw = block.encode(&key).unwrap();
        let back = Superblock::decode(&raw).unwrap();
        Superblock::verify(&raw, &key).unwrap();
        assert_eq!(back.toc_map, block.toc_map);
        assert_eq!(back.generation, 9);
        assert!(back.clean);
        assert_eq!(*back.key_slot.unlock(Some("pw")).unwrap(), key);
        assert!(back.key_slot.unlock(Some("nope")).is_err());
        assert!(matches!(
            back.key_slot.unlock(None),
            Err(Error::MissingPassword)
        ));
        assert!(Superblock::verify(&raw, &[5; 32]).is_err());

        let mut torn = raw.clone();
        torn[50] ^= 1;
        assert!(Superblock::decode(&torn).is_err());

        let mut unknown = block.clone();
        unknown.required_features = 2;
        let raw = unknown.encode(&key).unwrap();
        assert!(matches!(
            Superblock::decode(&raw),
            Err(Error::Unsupported(_))
        ));
    }
}
