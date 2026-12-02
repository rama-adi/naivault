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

use hmac::{Hmac, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::page_crypto::{KEY_LEN, PAGE_SIZE, hkdf, open_blob, seal_blob};

pub const MAGIC: [u8; 8] = *b"NVLHD\r\n\x1a";
pub const FORMAT_VERSION: u32 = 1;
pub const MAX_TOC_EXTENTS: usize = 128;
/// The container is still being written by a conversion.
pub const FEATURE_INCOMPLETE: u64 = 1;
const KNOWN_REQUIRED: u64 = FEATURE_INCOMPLETE;

const KEY_SLOT_AT: usize = 64;
const TOC_COUNT_AT: usize = 160;
const TOC_MAP_AT: usize = 164;
const AUTH_AT: usize = TOC_MAP_AT + MAX_TOC_EXTENTS * 12;
const CRC_AT: usize = AUTH_AT + 32;
pub(crate) const SUPERBLOCK_LEN: usize = CRC_AT + 4;
const WRAPPED_LEN: usize = 60;
pub const SALT_LEN: usize = 16;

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

#[derive(Debug, Clone)]
pub struct Superblock {
    pub required_features: u64,
    pub compat_features: u64,
    pub container_uuid: [u8; 16],
    pub generation: u64,
    pub key_epoch: u32,
    pub clean: bool,
    pub key_slot: KeySlot,
    /// The index's extents in logical order: `(start_page, page_count)`.
    pub toc_map: Vec<(u64, u32)>,
}

impl Superblock {
    pub(crate) fn toc_capacity_pages(&self) -> u64 {
        self.toc_map
            .iter()
            .map(|(_, count)| u64::from(*count))
            .sum()
    }

    /// Serializes the slot, authenticated under `vault_key`.
    pub(crate) fn encode(&self, vault_key: &[u8; KEY_LEN]) -> Result<Vec<u8>> {
        if self.toc_map.len() > MAX_TOC_EXTENTS {
            return Err(Error::Invalid("too many index extents"));
        }
        let mut out = vec![0_u8; PAGE_SIZE];
        out[..8].copy_from_slice(&MAGIC);
        out[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        out[12..16].copy_from_slice(&(SUPERBLOCK_LEN as u32).to_le_bytes());
        out[16..24].copy_from_slice(&self.required_features.to_le_bytes());
        out[24..32].copy_from_slice(&self.compat_features.to_le_bytes());
        out[32..48].copy_from_slice(&self.container_uuid);
        out[48..56].copy_from_slice(&self.generation.to_le_bytes());
        out[56..60].copy_from_slice(&self.key_epoch.to_le_bytes());
        out[60] = u8::from(self.clean);
        let slot = &mut out[KEY_SLOT_AT..KEY_SLOT_AT + 96];
        match &self.key_slot {
            KeySlot::Open { vault_key } => {
                out[61] = 0;
                out[KEY_SLOT_AT..KEY_SLOT_AT + KEY_LEN].copy_from_slice(vault_key.as_ref());
            }
            KeySlot::Password { kdf, salt, wrapped } => {
                slot[0..4].copy_from_slice(&kdf.memory_cost_kib.to_le_bytes());
                slot[4..8].copy_from_slice(&kdf.time_cost.to_le_bytes());
                slot[8..12].copy_from_slice(&kdf.parallelism.to_le_bytes());
                slot[12..28].copy_from_slice(salt);
                slot[28..88].copy_from_slice(wrapped);
                out[61] = 1;
            }
        }
        out[TOC_COUNT_AT..TOC_COUNT_AT + 4]
            .copy_from_slice(&(self.toc_map.len() as u32).to_le_bytes());
        for (index, (start, count)) in self.toc_map.iter().enumerate() {
            let at = TOC_MAP_AT + index * 12;
            out[at..at + 8].copy_from_slice(&start.to_le_bytes());
            out[at + 8..at + 12].copy_from_slice(&count.to_le_bytes());
        }
        let auth = auth_tag(vault_key, &out[..AUTH_AT])?;
        out[AUTH_AT..CRC_AT].copy_from_slice(&auth);
        let crc = crc32c(&out[..CRC_AT]);
        out[CRC_AT..SUPERBLOCK_LEN].copy_from_slice(&crc.to_le_bytes());
        Ok(out)
    }

    /// Parses a slot and checks its crc. Authentication needs the vault key
    /// and happens later, in [`Self::verify`].
    pub(crate) fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < SUPERBLOCK_LEN || raw[..8] != MAGIC {
            return Err(Error::NotContainer);
        }
        let u32_at = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());
        if u32_at(8) != FORMAT_VERSION {
            return Err(Error::Unsupported("format version"));
        }
        if u32_at(12) as usize != SUPERBLOCK_LEN {
            return Err(Error::corrupt("superblock length"));
        }
        if crc32c(&raw[..CRC_AT]) != u32_at(CRC_AT) {
            return Err(Error::corrupt("superblock checksum"));
        }
        let required_features = u64_at(16);
        if required_features & !KNOWN_REQUIRED != 0 {
            return Err(Error::Unsupported("required feature"));
        }
        let slot = &raw[KEY_SLOT_AT..KEY_SLOT_AT + 96];
        let key_slot = match raw[61] {
            0 => KeySlot::Open {
                vault_key: Zeroizing::new(slot[..KEY_LEN].try_into().unwrap()),
            },
            1 => KeySlot::Password {
                kdf: KdfParams {
                    memory_cost_kib: u32::from_le_bytes(slot[0..4].try_into().unwrap()),
                    time_cost: u32::from_le_bytes(slot[4..8].try_into().unwrap()),
                    parallelism: u32::from_le_bytes(slot[8..12].try_into().unwrap()),
                },
                salt: slot[12..28].try_into().unwrap(),
                wrapped: slot[28..88].try_into().unwrap(),
            },
            _ => return Err(Error::Unsupported("key slot kind")),
        };
        let toc_count = u32_at(TOC_COUNT_AT) as usize;
        if toc_count > MAX_TOC_EXTENTS {
            return Err(Error::corrupt("index extent count"));
        }
        let toc_map = (0..toc_count)
            .map(|index| {
                let at = TOC_MAP_AT + index * 12;
                (u64_at(at), u32_at(at + 8))
            })
            .collect();
        Ok(Self {
            required_features,
            compat_features: u64_at(24),
            container_uuid: raw[32..48].try_into().unwrap(),
            generation: u64_at(48),
            key_epoch: u32_at(56),
            clean: raw[60] != 0,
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
            toc_map: vec![(16, 256), (900, 32)],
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
