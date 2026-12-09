//! The superblock: two plaintext slots holding everything needed before
//! unlock (app id, key slots, flags), the index extent map, and the
//! embedded write-ahead log extent.
//!
//! # Slots and updates
//!
//! Pages 0 and 1 hold superblock slots A and B; pages 2..=8 and 9..=15 hold
//! their respective key-slot metadata areas ([`META_AREA_PAGES`] each).
//! Each update encodes into the inactive slot with `generation + 1`, writes
//! its metadata area (if non-empty), writes the 4 KiB superblock page, and
//! syncs ([`Core::commit_superblock`](crate::pages::Core::commit_superblock)).
//! Because the superblock stores the metadata area's length and SHA-256, a
//! torn write leaves a slot that fails to decode and open falls back to the
//! previous generation.
//!
//! The superblock is written on a writable open (`key_epoch + 1`,
//! `clean = 0`), on a clean close (`clean = 1`), when the index extent map
//! grows or an index extent moves, when the embedded log extent is
//! created or grows, and by key slot and `INCOMPLETE` changes. Data commits
//! never write it: they go through the index's write-ahead log, so the
//! superblock cannot disagree with a committed transaction.
//!
//! # Layout
//!
//! [`RawSuperblock`], 3820 bytes ([`SUPERBLOCK_LEN`]), zero-padded to 4096:
//!
//! ```text
//! offset size field              notes
//!    0     8  magic              MAGIC
//!    8     4  format_version     u32, FORMAT_VERSION (1)
//!   12     4  superblock_len     u32, 3820: bytes covered, crc32c included
//!   16     8  required_features  u64; an unknown set bit refuses the open.
//!                                bit 0 (0x1): INCOMPLETE
//!   24     8  compat_features    u64; written 0, unknown bits ignored
//!   32    16  container_uuid     random UUID v4 from creation; in every page's AAD
//!   48    16  app_id             authenticated application id, all zero for none
//!   64     8  generation         u64, starts at 1, +1 per superblock write
//!   72     4  key_epoch          u32, starts at 1, +1 per writable open
//!   76     1  clean              0 while open for writing, 1 after a clean close
//!   77     1  key_mode           0 open, 1 locked
//!   78     1  key_slot_count     1 when open; 1..=16 when locked
//!   79     1  reserved           0
//!   80     4  next_slot_id       u32, next SlotId to assign (starts at 1)
//!   84     4  wal_pages          u32, embedded log extent pages (0 if none)
//!   88     8  wal_start          u64, embedded log extent start page (0 if none)
//!   96  2112  key_slots          16 x 132-byte RawKeySlot; unused entries zero
//! 2208     4  toc_count          u32, entries in use in toc_map (0..=128)
//! 2212  1536  toc_map            128 x (start_page u64, page_count u32); unused zero
//! 3748     4  meta_len           u32, bytes in use of this slot's metadata area
//! 3752    32  meta_hash          SHA-256 of those bytes (of "" when meta_len is 0)
//! 3784    32  auth               HMAC-SHA256(sb_hmac_key, bytes 0..3784)
//! 3816     4  crc32c             CRC-32C (Castagnoli) of bytes 0..3816
//! ```
//!
//! `auth` covers the metadata area through `meta_hash`. `sb_hmac_key` is
//! derived from the vault key ([`crate::crypto`]). Logical index page `L`
//! is in the `toc_map` entry whose running page count covers it, at
//! `start_page + (L - pages before the entry)`.
//!
//! # Key slots
//!
//! Each [`RawKeySlot`] is 132 bytes:
//!
//! ```text
//! offset size field     notes
//!    0     4  slot_id   u32, non-zero, stable for the slot's life
//!    4     1  kind      0 open, 1 password, 2 raw key, 3 custom
//!    5     1  reserved  0
//!    6     2  meta_len  u16, custom slots: bytes of the metadata area it owns
//!                       (0..=4096); 0 for the other kinds
//!    8    60  wrapped   open: the vault key, then 28 zero bytes;
//!                       locked kinds: nonce (12) || ciphertext (32) || tag (16),
//!                       AES-256-GCM of the vault key under the slot's KEK, empty AAD
//!   68    64  params    by kind, below
//! ```
//!
//! `params` by kind:
//!
//! - Open (`key_mode` 0, exactly one slot): zero.
//! - Password: [`RawPasswordParams`]: `algorithm` (16 bytes, the
//!   [`KdfName`], UTF-8, NUL-padded), `salt` (16 bytes, random per slot),
//!   `memory_cost_kib`, `time_cost`, `parallelism` (`u32` each), 20 zero
//!   bytes. `KEK = KDF(password, salt, costs)` by the
//!   [`PasswordKdf`] registered under that name; the costs mean what that
//!   algorithm says. For `"argon2id"`: Argon2id v0x13, memory in KiB,
//!   passes, lanes, 32-byte output. An unknown name still decodes; only
//!   unlocking that slot with a password fails, with
//!   [`Error::KdfUnavailable`].
//! - Raw key: [`RawTaggedParams`]: a 16-byte [`SlotTag`] naming where the
//!   key comes from (`"nvlhd-recovery"` is [`SlotTag::RECOVERY`]), 48 zero
//!   bytes. The KEK is the caller's 32-byte key.
//! - Custom: the same tagged layout, the tag naming the [`Unlocker`]. The
//!   slot's public metadata is the next `meta_len` bytes of the metadata
//!   area, which is the concatenation of the custom slots' metadata in slot
//!   order. The KEK comes from the `Unlocker`.
//!
//! Open and locked slots never mix, and a locked container keeps at least
//! one slot: removing the last one is refused.
//!
//! # Choosing and verifying a slot
//!
//! [`Superblock::decode`] rejects a slot when:
//!
//! - `magic` differs: [`Error::NotContainer`];
//! - `format_version` is not 1, `required_features` has an unknown bit,
//!   `key_mode` is not 0 or 1, or a slot's `kind` is unknown:
//!   [`Error::Unsupported`];
//! - `superblock_len` is not 3820, `crc32c` fails, `meta_len` exceeds
//!   [`MAX_META_AREA_LEN`], `meta_hash` fails, the custom slots' `meta_len`s
//!   do not sum to `meta_len`, an open container has other than one open
//!   slot, a locked container has 0 or more than 16 slots, a slot id is 0,
//!   or `toc_count` exceeds 128: [`Error::Corrupt`].
//!
//! The open then ([`Container::open_with`](crate::Container)):
//!
//! 1. Takes the decoded slot with the higher `generation`. If neither
//!    decodes: [`Error::NotContainer`] when neither has the magic, else the
//!    failing slot's error.
//! 2. Refuses a different `app_id` than the caller asked for
//!    ([`Error::AppIdMismatch`]), then `INCOMPLETE` unless the caller
//!    allowed it ([`Error::Incomplete`]). No KDF has run yet.
//! 3. Unlocks the vault key ([`KeySlots::unlock`]), trying each credential
//!    in the order given against every slot it fits (passwords against
//!    password slots, raw keys against raw-key slots with the same tag,
//!    `Unlocker`s against custom slots with the same tag). Password slots
//!    whose KDF is unregistered or exceeds the ceiling for its algorithm
//!    are skipped. If [`Options::slot`](crate::Options::slot) names a
//!    missing slot, open fails with
//!    [`Error::NotFound`]`(`[`Entity::KeySlot`]`)`. If no slot fits, open
//!    fails with [`Error::NoMatchingSlot`]. If every fitting slot fails,
//!    open returns the most specific error seen: an `Unlocker` or KDF
//!    failure, then [`Error::KdfUnavailable`], then
//!    [`Error::KdfTooExpensive`], else [`Error::WrongKey`].
//! 4. Verifies `auth` in constant time ([`Superblock::verify`]). A mismatch
//!    is [`Error::Corrupt`]; there is no fallback to the other slot.
//! 5. Takes the storage lock, and for a writable open writes the next
//!    slot with `key_epoch + 1` and `clean = 0` before any arena page.
//!
//! # Design note: superblock extensions (not implemented)
//!
//! For metadata that must be readable before unlock and does not fit the
//! slot (more than 16 key slots, post-quantum or threshold key wraps,
//! pre-unlock display metadata, a whole-container Merkle root), the
//! proposal is one contiguous arena extent referenced from the superblock
//! with its hash. Data that can wait for unlock belongs in the index.
//!
//! - A required feature bit `FEATURE_SB_EXT = 1 << 1` (or a compat bit when
//!   every record is optional) and a 48-byte descriptor in the slot's 276
//!   spare bytes (3820..4096 is outside `auth` and `crc32c` today, so the
//!   descriptor needs a new `superblock_len`): `ext_start: u64`,
//!   `ext_pages: u32`, `ext_len: u32`, `ext_hash: [u8; 32]` (BLAKE3 of the
//!   `ext_len` bytes). One contiguous read on `peek`/open, hash checked
//!   before parsing; the hash under `auth` stops an older extent being
//!   swapped in. Readers should cap `ext_len` (16 MiB) before allocating.
//! - Contents: back-to-back records, 4-byte aligned: `flags: u16`,
//!   `name_len: u8` (1..=255), `reserved: u8`, `payload_len: u32`, the
//!   name (lowercase ASCII, digits, `.`, `-`, `_`), the payload. Names are
//!   `nvlhd.*` for the crate and reverse-DNS for applications. Flag bit 0
//!   marks a record required: an unknown required record refuses the open
//!   with [`Error::Unsupported`]; an unknown optional one is skipped.
//! - Updates use the same order as moving an index extent
//!   ([`crate::maintenance::compact`]): claim a free range, write and sync
//!   the new extent, commit the superblock, free the old extent in an index
//!   transaction. A crash before the superblock commit leaves the old
//!   extent in force; after it, the new one. Either way reconcile
//!   ([`crate::maintenance::recover`]) returns the orphan.
//!   `used_ranges`, `settle_arena_end` and compaction must treat the extent
//!   as live, as they do the index and log extents.
//!
//! Open questions: whether the descriptor joins the authenticated range by
//! growing `superblock_len` (a format change) or by a separate MAC, and
//! whether a linked list of extents is ever needed (it is not proposed: it
//! breaks the single A/B flip and costs a round trip per link on network
//! storage).

use std::fmt;
use std::mem::{offset_of, size_of};
use std::num::NonZeroU32;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout, Unaligned, transmute};
use zeroize::Zeroizing;

use crate::crypto::kdf::{KdfParams, PasswordKdf, PasswordKdfs};
use crate::crypto::keys::{Kek, RecoveryKey, Unlocker};
use crate::crypto::page_crypto::{KEY_LEN, PAGE_SIZE, hkdf, open_blob, seal_blob};
use crate::error::{Entity, Error, Result};
use crate::ids::{KdfName, SlotTag};
use crate::pages::PageSpan;

/// The bytes every superblock slot starts with.
pub const MAGIC: [u8; 8] = *b"NVLHD\r\n\x1a";
pub(crate) const FORMAT_VERSION: u32 = 1;
pub(crate) const MAX_TOC_EXTENTS: usize = 128;
/// The most key slots a container can have.
pub const MAX_KEY_SLOTS: usize = 16;
pub(crate) const APP_ID_LEN: usize = 16;
pub(crate) const SLOT_TAG_LEN: usize = 16;
/// The most public metadata one custom key slot can keep.
pub const MAX_CUSTOM_META_LEN: usize = 4096;
/// Pages of slot metadata per superblock slot.
pub(crate) const META_AREA_PAGES: u64 = 7;
/// The most slot metadata all custom key slots together can keep.
pub const MAX_META_AREA_LEN: usize = META_AREA_PAGES as usize * PAGE_SIZE;
/// The container is still being written by a conversion.
pub(crate) const FEATURE_INCOMPLETE: u64 = 1;
const KNOWN_REQUIRED: u64 = FEATURE_INCOMPLETE;

const WRAPPED_LEN: usize = 60;
/// Bytes in a password slot's random salt.
pub const SALT_LEN: usize = 16;
const PARAMS_LEN: usize = 64;

/// Stable, non-zero identifier for a key slot inside a container.
/// Deleting one slot never shifts another slot's [`SlotId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SlotId(NonZeroU32);

impl SlotId {
    /// The slot id `raw`, or `None` for 0.
    #[must_use]
    pub fn new(raw: u32) -> Option<Self> {
        NonZeroU32::new(raw).map(Self)
    }

    /// The id as a number, never 0.
    #[must_use]
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

impl fmt::Display for SlotId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Public, non-secret description of one key slot, readable with
/// [`Container::peek`](crate::Container::peek) before unlocking.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct SlotInfo {
    /// The slot's id, stable while it exists.
    pub id: SlotId,
    /// Its kind and public parameters.
    pub kind: SlotKind,
}

/// What kind of key slot it is, and its public parameters.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum SlotKind {
    /// No protection: the container opens without credentials.
    Open,
    /// A password, stretched with a [`PasswordKdf`]
    /// (Argon2id unless another was chosen).
    Password {
        /// The algorithm and costs it was made with.
        kdf: KdfParams,
    },
    /// A raw key; [`SlotTag::RECOVERY`] marks a recovery key.
    RawKey {
        /// The public label saying where its key comes from.
        tag: SlotTag,
    },
    /// Your own authentication; `metadata` is what the [`Unlocker`] gets
    /// back.
    Custom {
        /// The tag naming the [`Unlocker`] that handles it.
        tag: SlotTag,
        /// The public metadata stored with the slot when it was made.
        metadata: Vec<u8>,
    },
}

impl fmt::Debug for SlotKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open => f.write_str("Open"),
            Self::Password { kdf } => f.debug_struct("Password").field("kdf", kdf).finish(),
            Self::RawKey { tag } => f.debug_struct("RawKey").field("tag", tag).finish(),
            Self::Custom { tag, metadata } => f
                .debug_struct("Custom")
                .field("tag", tag)
                .field("metadata", &Metadata(metadata))
                .finish(),
        }
    }
}

/// Metadata as text when it is printable, else as hex.
struct Metadata<'a>(&'a [u8]);

impl fmt::Debug for Metadata<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match std::str::from_utf8(self.0) {
            Ok(text) if !text.chars().any(char::is_control) => write!(f, "{text:?}"),
            _ => {
                f.write_str("0x")?;
                for byte in self.0 {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
        }
    }
}

/// A custom key slot, as an [`Unlocker`] sees it: enough to derive or
/// unwrap its key-encryption key with external authentication (FIDO2 or
/// YubiKey, Touch ID, Windows Hello, a KMS, X25519).
#[derive(Clone, Copy)]
pub struct CustomSlotRef<'a> {
    /// The slot's id.
    pub id: SlotId,
    /// The slot's tag, the same as the [`Unlocker`]'s.
    pub tag: SlotTag,
    /// The public metadata stored with the slot when it was made.
    pub metadata: &'a [u8],
}

impl fmt::Debug for CustomSlotRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomSlotRef")
            .field("id", &self.id)
            .field("tag", &self.tag)
            .field("metadata", &Metadata(self.metadata))
            .finish()
    }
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
    reserved: u8,
    /// Custom slots: bytes of the metadata area this slot uses.
    meta_len: U16,
    wrapped: [u8; WRAPPED_LEN],
    params: [u8; PARAMS_LEN],
}

#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawPasswordParams {
    algorithm: [u8; KDF_NAME_LEN],
    salt: [u8; SALT_LEN],
    memory_cost_kib: U32,
    time_cost: U32,
    parallelism: U32,
    reserved: [u8; PARAMS_LEN - KDF_NAME_LEN - SALT_LEN - 12],
}

const KDF_NAME_LEN: usize = 16;

#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawTaggedParams {
    tag: [u8; SLOT_TAG_LEN],
    reserved: [u8; PARAMS_LEN - SLOT_TAG_LEN],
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
    meta_len: U32,
    meta_hash: [u8; 32],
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
    assert!(offset_of!(RawPasswordParams, salt) == 16);
    assert!(offset_of!(RawPasswordParams, memory_cost_kib) == 32);
    assert!(offset_of!(RawPasswordParams, reserved) == 44);
    assert!(size_of::<RawTaggedParams>() == PARAMS_LEN);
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
    assert!(offset_of!(RawSuperblock, meta_len) == 3748);
    assert!(offset_of!(RawSuperblock, meta_hash) == 3752);
    assert!(AUTH_AT == 3784);
    assert!(CRC_AT == 3816);
    assert!(SUPERBLOCK_LEN == 3820);
    assert!(SUPERBLOCK_LEN <= PAGE_SIZE);
};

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
        tag: SlotTag,
    },
    Custom {
        tag: SlotTag,
        metadata: Vec<u8>,
    },
}

impl LockedSlotDetail {
    fn kind(&self) -> SlotKind {
        match self {
            Self::Password { kdf, .. } => SlotKind::Password { kdf: *kdf },
            Self::RawKey { tag } => SlotKind::RawKey { tag: *tag },
            Self::Custom { tag, metadata } => SlotKind::Custom {
                tag: *tag,
                metadata: metadata.clone(),
            },
        }
    }
}

impl fmt::Debug for LockedSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LockedSlot(#{}, {:?})", self.id, self.detail.kind())
    }
}

impl LockedSlot {
    fn unwrap_with_kek(&self, kek: &Kek) -> Option<Zeroizing<[u8; KEY_LEN]>> {
        let plain = Zeroizing::new(open_blob(kek.as_bytes(), &self.wrapped).ok()?);
        let key: [u8; KEY_LEN] = plain.as_slice().try_into().ok()?;
        Some(Zeroizing::new(key))
    }

    fn info(&self) -> SlotInfo {
        SlotInfo {
            id: self.id,
            kind: self.detail.kind(),
        }
    }
}

/// All key slots of a container: either unwrapped (`Open`) or 1..=[`MAX_KEY_SLOTS`]
/// mixed locked slots (`Password`, `RawKey`, `Custom`) all wrapping the same
/// vault key. Mixing open and locked slots or having zero slots is unrepresentable.
#[derive(Clone)]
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

/// Never prints the vault key of an open slot.
impl fmt::Debug for KeySlots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { id, .. } => f
                .debug_struct("Open")
                .field("id", id)
                .finish_non_exhaustive(),
            Self::Locked { next_id, slots } => f
                .debug_struct("Locked")
                .field("next_id", next_id)
                .field("slots", slots)
                .finish(),
        }
    }
}

/// One credential an open offers, tried in the order given.
#[derive(Clone, Copy)]
pub(crate) enum Credential<'a> {
    Password(&'a str),
    /// A raw key for the raw-key slots tagged `tag` (any tag if `None`).
    RawKey {
        kek: &'a Kek,
        tag: Option<SlotTag>,
    },
    Unlocker(&'a dyn Unlocker),
}

impl fmt::Debug for Credential<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password(_) => f.write_str("Password(..)"),
            Self::RawKey { tag, .. } => write!(f, "RawKey({tag:?})"),
            Self::Unlocker(unlocker) => write!(f, "Unlocker({:?})", unlocker.tag()),
        }
    }
}

/// How an open may unlock: which credentials, which slot, with which
/// password KDFs, at what cost.
pub(crate) struct UnlockRequest<'r, 'a> {
    pub credentials: &'r [Credential<'a>],
    pub only_slot: Option<SlotId>,
    pub kdfs: &'r PasswordKdfs,
    /// Ceilings set for particular algorithms; the others use their
    /// KDF's [`PasswordKdf::default_max`].
    pub max_kdf: &'r [KdfParams],
}

impl UnlockRequest<'_, '_> {
    /// Whether `params`, derived by `kdf`, cost more than allowed.
    fn too_expensive(&self, kdf: &dyn PasswordKdf, params: &KdfParams) -> bool {
        self.max_kdf
            .iter()
            .find(|max| max.algorithm == params.algorithm)
            .copied()
            .or_else(|| kdf.default_max())
            .is_some_and(|max| max.algorithm == params.algorithm && kdf.exceeds(params, &max))
    }
}

/// The vault key, the slot that gave it (`None` when unprotected) and the
/// password that did, if one did.
pub(crate) struct Unlocked<'a> {
    pub vault_key: Zeroizing<[u8; KEY_LEN]>,
    pub slot: Option<SlotId>,
    pub password: Option<&'a str>,
}

impl KeySlots {
    pub(crate) fn from_single(slot: KeySlot) -> Self {
        let first_id = SlotId::new(1).unwrap();
        match slot.0 {
            SlotData::Open { vault_key } => Self::Open {
                id: first_id,
                vault_key,
            },
            SlotData::Locked { wrapped, detail } => Self::Locked {
                next_id: 2,
                slots: vec![LockedSlot {
                    id: first_id,
                    wrapped,
                    detail,
                }],
            },
        }
    }

    /// Locked slots for each spec, in order, deriving passwords with `kdfs`.
    pub(crate) fn from_specs(
        vault_key: &[u8; KEY_LEN],
        specs: &[KeySpec<'_>],
        kdfs: &PasswordKdfs,
    ) -> Result<Self> {
        let (first, rest) = specs
            .split_first()
            .ok_or(Error::Invalid("at least one key slot is needed"))?;
        let mut slots = Self::from_single(KeySlot::wrap(vault_key, first, kdfs)?);
        for spec in rest {
            slots.add(vault_key, spec, kdfs)?;
        }
        Ok(slots)
    }

    /// The id the next added slot gets.
    pub(crate) fn next_id(&self) -> Option<SlotId> {
        match self {
            Self::Open { .. } => None,
            Self::Locked { next_id, .. } => SlotId::new(*next_id),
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

    /// Unlocks the vault key with the first credential and slot that fit.
    pub(crate) fn unlock<'a>(&self, request: &UnlockRequest<'_, 'a>) -> Result<Unlocked<'a>> {
        let slots = match self {
            Self::Open { vault_key, .. } if request.credentials.is_empty() => {
                return Ok(Unlocked {
                    vault_key: vault_key.clone(),
                    slot: None,
                    password: None,
                });
            }
            Self::Open { .. } => return Err(Error::NotProtected),
            Self::Locked { .. } if request.credentials.is_empty() => {
                return Err(Error::CredentialsRequired);
            }
            Self::Locked { slots, .. } => slots,
        };
        let candidates = || {
            slots
                .iter()
                .filter(|slot| request.only_slot.is_none_or(|only| only == slot.id))
        };
        // Why nothing unlocked, most telling first.
        let mut failure: Option<Error> = None;
        let mut fitted = false;
        let note = |error: Error, failure: &mut Option<Error>| {
            let rank = |e: &Error| match e {
                Error::Unlocker { .. } | Error::Kdf { .. } => 3,
                Error::KdfUnavailable { .. } => 2,
                Error::KdfTooExpensive { .. } => 1,
                _ => 0,
            };
            if failure
                .as_ref()
                .is_none_or(|have| rank(&error) > rank(have))
            {
                *failure = Some(error);
            }
        };
        for credential in request.credentials {
            for slot in candidates() {
                let kek = match (*credential, &slot.detail) {
                    (Credential::Password(password), LockedSlotDetail::Password { kdf, salt }) => {
                        fitted = true;
                        let Some(imp) = request.kdfs.get(kdf.algorithm) else {
                            note(
                                Error::KdfUnavailable {
                                    slot: slot.id,
                                    name: kdf.algorithm,
                                },
                                &mut failure,
                            );
                            continue;
                        };
                        if request.too_expensive(imp, kdf) {
                            note(
                                Error::KdfTooExpensive {
                                    slot: slot.id,
                                    kdf: *kdf,
                                },
                                &mut failure,
                            );
                            continue;
                        }
                        match imp.derive(password.as_bytes(), salt, kdf) {
                            Ok(kek) => kek,
                            Err(source) => {
                                note(
                                    Error::Kdf {
                                        name: kdf.algorithm,
                                        source,
                                    },
                                    &mut failure,
                                );
                                continue;
                            }
                        }
                    }
                    (Credential::RawKey { kek, tag }, LockedSlotDetail::RawKey { tag: have })
                        if tag.is_none_or(|tag| tag == *have) =>
                    {
                        fitted = true;
                        kek.clone()
                    }
                    (
                        Credential::Unlocker(unlocker),
                        LockedSlotDetail::Custom { tag, metadata },
                    ) if unlocker.tag() == *tag => {
                        fitted = true;
                        let slot_ref = CustomSlotRef {
                            id: slot.id,
                            tag: *tag,
                            metadata,
                        };
                        match unlocker.unlock(&slot_ref) {
                            Ok(Some(kek)) => kek,
                            Ok(None) => continue,
                            Err(source) => {
                                note(
                                    Error::Unlocker {
                                        slot: slot.id,
                                        tag: *tag,
                                        source,
                                    },
                                    &mut failure,
                                );
                                continue;
                            }
                        }
                    }
                    _ => continue,
                };
                if let Some(vault_key) = slot.unwrap_with_kek(&kek) {
                    return Ok(Unlocked {
                        vault_key,
                        slot: Some(slot.id),
                        password: match credential {
                            Credential::Password(password) => Some(password),
                            _ => None,
                        },
                    });
                }
            }
        }
        if !fitted {
            return Err(
                if request.only_slot.is_some() && candidates().next().is_none() {
                    Error::NotFound(Entity::KeySlot)
                } else {
                    Error::NoMatchingSlot
                },
            );
        }
        Err(failure.unwrap_or(Error::WrongKey))
    }

    /// Adds a slot for `spec`, returning its id. An unprotected container
    /// has exactly one open slot; give it a key with `set_keys` instead.
    pub(crate) fn add(
        &mut self,
        vault_key: &[u8; KEY_LEN],
        spec: &KeySpec<'_>,
        kdfs: &PasswordKdfs,
    ) -> Result<SlotId> {
        let Self::Locked { next_id, slots } = self else {
            return Err(Error::Invalid(
                "an unprotected container has no key slots to add to; use set_keys",
            ));
        };
        if slots.len() >= MAX_KEY_SLOTS {
            return Err(Error::Invalid("all 16 key slots are in use"));
        }
        let SlotData::Locked { wrapped, detail } = KeySlot::wrap(vault_key, spec, kdfs)?.0 else {
            unreachable!("a key spec always wraps the key");
        };
        let id = SlotId::new(*next_id).ok_or(Error::Unsupported("key slot id exhausted"))?;
        *next_id = next_id
            .checked_add(1)
            .ok_or(Error::Unsupported("key slot id exhausted"))?;
        slots.push(LockedSlot {
            id,
            wrapped,
            detail,
        });
        check_meta_area(slots)?;
        Ok(id)
    }

    /// Replaces slot `id` with one for `spec`, keeping its id and place.
    pub(crate) fn replace(
        &mut self,
        id: SlotId,
        vault_key: &[u8; KEY_LEN],
        spec: &KeySpec<'_>,
        kdfs: &PasswordKdfs,
    ) -> Result<()> {
        let Self::Locked { slots, .. } = self else {
            return Err(Error::NotFound(Entity::KeySlot));
        };
        let slot = slots
            .iter_mut()
            .find(|slot| slot.id == id)
            .ok_or(Error::NotFound(Entity::KeySlot))?;
        let SlotData::Locked { wrapped, detail } = KeySlot::wrap(vault_key, spec, kdfs)?.0 else {
            unreachable!("a key spec always wraps the key");
        };
        slot.wrapped = wrapped;
        slot.detail = detail;
        check_meta_area(slots)
    }

    pub(crate) fn remove(&mut self, id: SlotId) -> Result<()> {
        let Self::Locked { slots, .. } = self else {
            return Err(Error::Invalid(
                "an unprotected container has no key slot to remove; use remove_protection",
            ));
        };
        let pos = slots
            .iter()
            .position(|s| s.id == id)
            .ok_or(Error::NotFound(Entity::KeySlot))?;
        if slots.len() <= 1 {
            return Err(Error::Invalid("cannot remove the last key slot"));
        }
        slots.remove(pos);
        Ok(())
    }
}

/// Refuses slots whose metadata together overflow the metadata area.
fn check_meta_area(slots: &[LockedSlot]) -> Result<()> {
    let total: usize = slots
        .iter()
        .map(|slot| match &slot.detail {
            LockedSlotDetail::Custom { metadata, .. } => metadata.len(),
            _ => 0,
        })
        .sum();
    if total > MAX_META_AREA_LEN {
        return Err(Error::Invalid(
            "custom key slot metadata exceeds the 28 KiB metadata area",
        ));
    }
    Ok(())
}

fn wrap_with_kek(kek: &Kek, vault_key: &[u8; KEY_LEN]) -> Result<[u8; WRAPPED_LEN]> {
    seal_blob(kek.as_bytes(), vault_key)?
        .try_into()
        .map_err(|_| Error::Crypto)
}

/// How to protect a container's key: one key slot to make, for
/// [`Options::protect`](crate::Options::protect),
/// [`Container::add_key_slot`](crate::Container::add_key_slot) and friends.
///
/// ```
/// use nvlhd::{KdfName, KdfParams, Kek, KeySpec, RecoveryKey, SlotTag};
/// let recovery = RecoveryKey::generate();
/// let keychain = Kek::random();
/// let specs = [
///     KeySpec::password("hunter2"),
///     KeySpec::password_with("hunter2", KdfParams::new(256 * 1024, 4, 1)),
///     // Needs a PasswordKdf of that name registered with Options::password_kdf.
///     KeySpec::password_with(
///         "hunter2",
///         KdfParams::for_algorithm(KdfName::new("pbkdf2-sha256"), 0, 600_000, 0),
///     ),
///     KeySpec::recovery(&recovery),
///     KeySpec::raw_key(&keychain, SlotTag::new("os-keychain")),
///     KeySpec::custom(&keychain, SlotTag::new("fido2-hmac-v1"), b"credential id"),
/// ];
/// ```
#[derive(Clone, Copy)]
pub struct KeySpec<'a>(pub(crate) Spec<'a>);

#[derive(Clone, Copy)]
pub(crate) enum Spec<'a> {
    Password {
        password: &'a str,
        kdf: KdfParams,
    },
    RawKey {
        kek: &'a Kek,
        tag: SlotTag,
    },
    Custom {
        kek: &'a Kek,
        tag: SlotTag,
        metadata: &'a [u8],
    },
}

impl<'a> KeySpec<'a> {
    /// The key wrapped under a key derived from `password` with
    /// [`KdfParams::DEFAULT`] (Argon2id).
    #[must_use]
    pub fn password(password: &'a str) -> Self {
        Self::password_with(password, KdfParams::DEFAULT)
    }

    /// [`Self::password`] with other key derivation parameters, or another
    /// algorithm: one registered with
    /// [`Options::password_kdf`](crate::Options::password_kdf), else
    /// making the slot is [`Error::Invalid`].
    #[must_use]
    pub fn password_with(password: &'a str, kdf: KdfParams) -> Self {
        Self(Spec::Password { password, kdf })
    }

    /// The key wrapped directly under `kek`, with a public `tag` naming
    /// where it comes from (an OS keychain, DPAPI, a key file).
    #[must_use]
    pub fn raw_key(kek: &'a Kek, tag: SlotTag) -> Self {
        Self(Spec::RawKey { kek, tag })
    }

    /// A recovery key slot: a raw key tagged [`SlotTag::RECOVERY`].
    #[must_use]
    pub fn recovery(key: &'a RecoveryKey) -> Self {
        Self::raw_key(key.kek(), SlotTag::RECOVERY)
    }

    /// The key wrapped under `kek` from your own authentication, with a
    /// public `tag` and up to [`MAX_CUSTOM_META_LEN`] bytes of public
    /// `metadata` (a credential id, salt or public key) that the
    /// [`Unlocker`] gets back. [`Container::enroll`](crate::Container::enroll)
    /// makes one from an [`Enroller`](crate::Enroller).
    #[must_use]
    pub fn custom(kek: &'a Kek, tag: SlotTag, metadata: &'a [u8]) -> Self {
        Self(Spec::Custom { kek, tag, metadata })
    }
}

impl fmt::Debug for KeySpec<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Spec::Password { kdf, .. } => write!(f, "KeySpec::Password({kdf:?})"),
            Spec::RawKey { tag, .. } => write!(f, "KeySpec::RawKey({tag:?})"),
            Spec::Custom { tag, .. } => write!(f, "KeySpec::Custom({tag:?})"),
        }
    }
}

/// One key slot built outside a container, for
/// [`Options::existing_key`](crate::Options::existing_key): carrying a vault
/// key, and how it was protected, over from another store.
#[derive(Clone)]
pub struct KeySlot(pub(crate) SlotData);

#[derive(Clone)]
pub(crate) enum SlotData {
    /// No protection: the vault key is stored unwrapped in the superblock,
    /// so anyone with the file can read the container (the threat model in
    /// [`crate::crypto`]).
    Open { vault_key: Zeroizing<[u8; KEY_LEN]> },
    Locked {
        wrapped: [u8; WRAPPED_LEN],
        detail: LockedSlotDetail,
    },
}

impl fmt::Debug for KeySlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            SlotData::Open { .. } => f.write_str("KeySlot::Unprotected"),
            SlotData::Locked { detail, .. } => write!(f, "KeySlot({:?})", detail.kind()),
        }
    }
}

impl KeySlot {
    /// No protection: the vault key itself, stored unwrapped.
    #[must_use]
    pub fn unprotected(vault_key: &[u8; KEY_LEN]) -> Self {
        Self(SlotData::Open {
            vault_key: Zeroizing::new(*vault_key),
        })
    }

    /// A password slot another store already made: its key derivation
    /// parameters, salt and wrapped key, in this crate's layout:
    /// `nonce (12) || ciphertext (32) || tag (16)`, the vault key sealed with
    /// AES-256-GCM under the password's key-encryption key, with no AAD.
    ///
    /// # Errors
    /// [`Error::Invalid`] if `wrapped` is not 60 bytes.
    pub fn wrapped_password(kdf: KdfParams, salt: [u8; SALT_LEN], wrapped: &[u8]) -> Result<Self> {
        Ok(Self(SlotData::Locked {
            wrapped: wrapped
                .try_into()
                .map_err(|_| Error::Invalid("wrapped key length"))?,
            detail: LockedSlotDetail::Password { kdf, salt },
        }))
    }

    /// A slot wrapping `vault_key` as `spec` says, deriving a password
    /// with the KDF in `kdfs` its parameters name.
    pub(crate) fn wrap(
        vault_key: &[u8; KEY_LEN],
        spec: &KeySpec<'_>,
        kdfs: &PasswordKdfs,
    ) -> Result<Self> {
        let (kek, detail) = match spec.0 {
            Spec::Password { password, kdf } => {
                let salt: [u8; SALT_LEN] = rand::random();
                (
                    kdfs.derive(password, &salt, &kdf)?,
                    LockedSlotDetail::Password { kdf, salt },
                )
            }
            Spec::RawKey { kek, tag } => (kek.clone(), LockedSlotDetail::RawKey { tag }),
            Spec::Custom { kek, tag, metadata } => {
                if metadata.len() > MAX_CUSTOM_META_LEN {
                    return Err(Error::Invalid("custom key slot metadata exceeds 4 KiB"));
                }
                (
                    kek.clone(),
                    LockedSlotDetail::Custom {
                        tag,
                        metadata: metadata.to_vec(),
                    },
                )
            }
        };
        Ok(Self(SlotData::Locked {
            wrapped: wrap_with_kek(&kek, vault_key)?,
            detail,
        }))
    }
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

/// A superblock ready to write: its page, and the bytes of its slot
/// metadata area (empty when no custom slot has metadata).
pub(crate) struct EncodedSuperblock {
    pub page: Vec<u8>,
    pub meta: Vec<u8>,
}

/// Where superblock slot `index` (0 or 1) keeps its page and its metadata
/// area, as byte offsets.
pub(crate) fn slot_offsets(index: usize) -> (u64, u64) {
    let page = index as u64 * PAGE_SIZE as u64;
    let meta = (2 + index as u64 * META_AREA_PAGES) * PAGE_SIZE as u64;
    (page, meta)
}

/// Writes an encoded superblock to slot `index`: the metadata area first,
/// then the page that hashes it. The caller syncs.
pub(crate) fn write_slot(
    index: usize,
    encoded: &EncodedSuperblock,
    mut write_at: impl FnMut(&[u8], u64) -> Result<()>,
) -> Result<()> {
    let (page, meta) = slot_offsets(index);
    if !encoded.meta.is_empty() {
        write_at(&encoded.meta, meta)?;
    }
    write_at(&encoded.page, page)
}

/// Reads and decodes slot `index`, returning the superblock and its raw
/// page (for [`Superblock::verify`] once unlocked).
pub(crate) fn read_slot(
    index: usize,
    mut read_at: impl FnMut(&mut [u8], u64) -> Result<()>,
) -> Result<(Superblock, Vec<u8>)> {
    let (page, meta) = slot_offsets(index);
    let mut raw = vec![0_u8; PAGE_SIZE];
    read_at(&mut raw, page)?;
    let sb = Superblock::decode(&raw, |len| {
        let mut bytes = vec![0_u8; len];
        read_at(&mut bytes, meta)?;
        Ok(bytes)
    })?;
    Ok((sb, raw))
}

impl Superblock {
    /// Serializes the slot, authenticated under `vault_key`.
    pub(crate) fn encode(&self, vault_key: &[u8; KEY_LEN]) -> Result<EncodedSuperblock> {
        let mut raw = RawSuperblock::new_zeroed();
        let mut meta = Vec::new();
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
                    let tagged = |tag: SlotTag| {
                        let mut p = RawTaggedParams::new_zeroed();
                        p.tag = tag.to_bytes();
                        transmute!(p)
                    };
                    match &src.detail {
                        LockedSlotDetail::Password { kdf, salt } => {
                            dst.kind = SLOT_KIND_PASSWORD;
                            let mut p = RawPasswordParams::new_zeroed();
                            p.algorithm = kdf.algorithm.to_bytes();
                            p.memory_cost_kib = kdf.memory_cost_kib.into();
                            p.time_cost = kdf.time_cost.into();
                            p.parallelism = kdf.parallelism.into();
                            p.salt = *salt;
                            dst.params = transmute!(p);
                        }
                        LockedSlotDetail::RawKey { tag } => {
                            dst.kind = SLOT_KIND_RAW_KEY;
                            dst.params = tagged(*tag);
                        }
                        LockedSlotDetail::Custom { tag, metadata } => {
                            dst.kind = SLOT_KIND_CUSTOM;
                            dst.meta_len = u16::try_from(metadata.len())
                                .map_err(|_| Error::Invalid("custom key slot metadata too long"))?
                                .into();
                            meta.extend_from_slice(metadata);
                            dst.params = tagged(*tag);
                        }
                    }
                }
            }
        }
        if meta.len() > MAX_META_AREA_LEN {
            return Err(Error::Invalid(
                "custom key slot metadata exceeds the 28 KiB metadata area",
            ));
        }
        raw.toc_count = (self.toc_map.extents().len() as u32).into();
        for (entry, (start, count)) in raw.toc_map.iter_mut().zip(self.toc_map.extents()) {
            entry.start_page = (*start).into();
            entry.page_count = (*count).into();
        }
        raw.meta_len = (meta.len() as u32).into();
        raw.meta_hash = Sha256::digest(&meta).into();
        raw.auth = auth_tag(vault_key, &raw.as_bytes()[..AUTH_AT])?;
        raw.crc32c = crc32c(&raw.as_bytes()[..CRC_AT]).into();
        let mut page = vec![0_u8; PAGE_SIZE];
        page[..SUPERBLOCK_LEN].copy_from_slice(raw.as_bytes());
        meta.resize(meta.len().next_multiple_of(PAGE_SIZE), 0);
        Ok(EncodedSuperblock { page, meta })
    }

    /// Parses a slot and checks its crc, reading its metadata area with
    /// `read_meta(len)` and checking that against the hash. Authentication
    /// needs the vault key and happens later, in [`Self::verify`].
    pub(crate) fn decode(
        raw: &[u8],
        read_meta: impl FnOnce(usize) -> Result<Vec<u8>>,
    ) -> Result<Self> {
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
        let meta_len = sb.meta_len.get() as usize;
        if meta_len > MAX_META_AREA_LEN {
            return Err(Error::corrupt("key slot metadata length"));
        }
        let meta = if meta_len == 0 {
            Vec::new()
        } else {
            read_meta(meta_len)?
        };
        if <[u8; 32]>::from(Sha256::digest(&meta)) != sb.meta_hash {
            return Err(Error::corrupt("key slot metadata hash"));
        }
        let mut meta_at = 0_usize;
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
                    let tag = || {
                        let p: RawTaggedParams = transmute!(raw_slot.params);
                        SlotTag::from_bytes(p.tag)
                    };
                    let detail = match raw_slot.kind {
                        SLOT_KIND_PASSWORD => {
                            let p: RawPasswordParams = transmute!(raw_slot.params);
                            LockedSlotDetail::Password {
                                kdf: KdfParams::for_algorithm(
                                    KdfName::from_bytes(p.algorithm),
                                    p.memory_cost_kib.get(),
                                    p.time_cost.get(),
                                    p.parallelism.get(),
                                ),
                                salt: p.salt,
                            }
                        }
                        SLOT_KIND_RAW_KEY => LockedSlotDetail::RawKey { tag: tag() },
                        SLOT_KIND_CUSTOM => {
                            let len = raw_slot.meta_len.get() as usize;
                            let metadata = meta
                                .get(meta_at..meta_at + len)
                                .ok_or_else(|| Error::corrupt("key slot metadata length"))?
                                .to_vec();
                            meta_at += len;
                            LockedSlotDetail::Custom {
                                tag: tag(),
                                metadata,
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
        if meta_at != meta_len {
            return Err(Error::corrupt("key slot metadata length"));
        }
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

    /// Checks the slot's HMAC under the unlocked vault key. The metadata
    /// area is covered through its hash.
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
    use crate::crypto::keys::unlock_fn;

    #[test]
    fn crc32c_known_value() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    static KDFS: std::sync::LazyLock<PasswordKdfs> =
        std::sync::LazyLock::new(PasswordKdfs::default);

    fn request<'r, 'a>(credentials: &'r [Credential<'a>]) -> UnlockRequest<'r, 'a> {
        UnlockRequest {
            credentials,
            only_slot: None,
            kdfs: &KDFS,
            max_kdf: &[],
        }
    }

    #[test]
    fn encode_decode_verify_mixed_slots_and_app_id() {
        let key = [4_u8; 32];
        let raw_kek = Kek::from_bytes([0xAA; KEY_LEN]);
        let custom_kek = Kek::from_bytes([0xBB; KEY_LEN]);
        let big_meta = vec![7_u8; 3000];
        let mut slots = KeySlots::from_specs(
            &key,
            &[KeySpec::password_with("pw1", KdfParams::INSECURE_FAST)],
            &KDFS,
        )
        .unwrap();
        let raw_id = slots
            .add(
                &key,
                &KeySpec::raw_key(&raw_kek, SlotTag::new("recovery")),
                &KDFS,
            )
            .unwrap();
        let custom_id = slots
            .add(
                &key,
                &KeySpec::custom(&custom_kek, SlotTag::new("fido2-hmac"), b"cred-1234"),
                &KDFS,
            )
            .unwrap();
        let big_id = slots
            .add(
                &key,
                &KeySpec::custom(&custom_kek, SlotTag::new("tpm2"), &big_meta),
                &KDFS,
            )
            .unwrap();
        assert_eq!(raw_id.get(), 2);
        assert_eq!(custom_id.get(), 3);
        assert_eq!(big_id.get(), 4);

        let app_id = crate::AppId::new("MYAPP-V1").to_bytes();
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
        let encoded = block.encode(&key).unwrap();
        assert_eq!(encoded.page.len(), PAGE_SIZE);
        assert_eq!(encoded.meta.len(), PAGE_SIZE);
        let meta = encoded.meta.clone();
        let back = Superblock::decode(&encoded.page, |len| Ok(meta[..len].to_vec())).unwrap();
        Superblock::verify(&encoded.page, &key).unwrap();
        assert_eq!(back.app_id, app_id);
        assert_eq!(back.toc_map, block.toc_map);
        assert_eq!(back.wal_extent, PageSpan::new(1024, 512));
        let infos = back.key_slots.infos();
        assert_eq!(infos.len(), 4);
        assert_eq!(
            infos[0].kind,
            SlotKind::Password {
                kdf: KdfParams::INSECURE_FAST
            }
        );
        assert_eq!(
            infos[3].kind,
            SlotKind::Custom {
                tag: SlotTag::new("tpm2"),
                metadata: big_meta.clone()
            }
        );

        let unlocked = back
            .key_slots
            .unlock(&request(&[Credential::Password("pw1")]))
            .unwrap();
        assert_eq!(*unlocked.vault_key, key);
        assert_eq!(unlocked.slot, SlotId::new(1));
        assert_eq!(unlocked.password, Some("pw1"));
        assert!(matches!(
            back.key_slots
                .unlock(&request(&[Credential::Password("nope")])),
            Err(Error::WrongKey)
        ));
        let raw = Credential::RawKey {
            kek: &raw_kek,
            tag: None,
        };
        assert_eq!(
            *back.key_slots.unlock(&request(&[raw])).unwrap().vault_key,
            key
        );

        // An unlocker sees only its tag's slots, with their metadata.
        let fido = unlock_fn(SlotTag::new("fido2-hmac"), |slot| {
            assert_eq!(slot.metadata, b"cred-1234");
            Ok(Some(Kek::from_bytes([0xBB; KEY_LEN])))
        });
        let unlocked = back
            .key_slots
            .unlock(&request(&[
                Credential::Password("wrong"),
                Credential::Unlocker(&fido),
            ]))
            .unwrap();
        assert_eq!(unlocked.slot, Some(custom_id));

        // Tampering with the metadata area fails its hash.
        let mut bad = meta.clone();
        bad[0] ^= 1;
        assert!(matches!(
            Superblock::decode(&encoded.page, |len| Ok(bad[..len].to_vec())),
            Err(Error::Corrupt(_))
        ));

        // Removing slot 1 keeps the other ids stable; the last cannot go.
        let mut mut_slots = back.key_slots;
        mut_slots.remove(SlotId::new(1).unwrap()).unwrap();
        mut_slots.remove(raw_id).unwrap();
        mut_slots.remove(big_id).unwrap();
        assert!(mut_slots.remove(custom_id).is_err());

        // Tampering with app_id fails CRC and HMAC.
        let mut tampered = encoded.page.clone();
        tampered[48] ^= 1;
        let read = |len: usize| Ok(meta[..len].to_vec());
        assert!(Superblock::decode(&tampered, read).is_err());
        let crc = crc32c(&tampered[..CRC_AT]);
        tampered[CRC_AT..SUPERBLOCK_LEN].copy_from_slice(&crc.to_le_bytes());
        assert!(Superblock::decode(&tampered, read).is_ok());
        assert!(Superblock::verify(&tampered, &key).is_err());
    }

    #[test]
    fn unlock_errors_say_what_went_wrong() {
        let key = [9_u8; 32];
        let kek = Kek::random();
        let slots = KeySlots::from_specs(&key, &[KeySpec::raw_key(&kek, SlotTag::RECOVERY)], &KDFS)
            .unwrap();
        // A password for a container without password slots.
        assert!(matches!(
            slots.unlock(&request(&[Credential::Password("pw")])),
            Err(Error::NoMatchingSlot)
        ));
        assert!(matches!(
            slots.unlock(&request(&[])),
            Err(Error::CredentialsRequired)
        ));
        // An unlocker's error beats a plain wrong key.
        let failing = unlock_fn(SlotTag::new("x"), |_| Err("device unplugged".into()));
        let custom = KeySlots::from_specs(
            &key,
            &[KeySpec::custom(&kek, SlotTag::new("x"), b"")],
            &KDFS,
        )
        .unwrap();
        let error = custom
            .unlock(&request(&[Credential::Unlocker(&failing)]))
            .err()
            .unwrap();
        assert!(matches!(error, Error::Unlocker { .. }), "{error:?}");
        assert!(error.to_string().contains("device unplugged"));

        // A password slot above the cost ceiling is refused, not derived.
        let costly = KdfParams::new(KdfParams::DEFAULT_MAX.memory_cost_kib + 1, 1, 1);
        let mut slots =
            KeySlots::from_specs(&key, &[KeySpec::raw_key(&kek, SlotTag::RECOVERY)], &KDFS)
                .unwrap();
        if let KeySlots::Locked { slots, .. } = &mut slots {
            slots.push(LockedSlot {
                id: SlotId::new(2).unwrap(),
                wrapped: [0; WRAPPED_LEN],
                detail: LockedSlotDetail::Password {
                    kdf: costly,
                    salt: [0; SALT_LEN],
                },
            });
        }
        assert!(matches!(
            slots.unlock(&request(&[Credential::Password("pw")])),
            Err(Error::KdfTooExpensive { kdf, .. }) if kdf == costly
        ));

        // A slot whose KDF is not registered beats both: the password may
        // be right.
        let missing = KdfName::new("missing");
        if let KeySlots::Locked { slots, .. } = &mut slots {
            slots.push(LockedSlot {
                id: SlotId::new(3).unwrap(),
                wrapped: [0; WRAPPED_LEN],
                detail: LockedSlotDetail::Password {
                    kdf: KdfParams::for_algorithm(missing, 1, 1, 1),
                    salt: [0; SALT_LEN],
                },
            });
        }
        assert!(matches!(
            slots.unlock(&request(&[Credential::Password("pw")])),
            Err(Error::KdfUnavailable { slot, name }) if slot.get() == 3 && name == missing
        ));
    }

    #[test]
    fn password_slots_store_their_algorithm() {
        let key = [3_u8; 32];
        let other = KdfParams::for_algorithm(KdfName::new("pbkdf2-sha256"), 7, 8, 9);
        let slots = KeySlots::Locked {
            next_id: 2,
            slots: vec![LockedSlot {
                id: SlotId::new(1).unwrap(),
                wrapped: [5; WRAPPED_LEN],
                detail: LockedSlotDetail::Password {
                    kdf: other,
                    salt: [6; SALT_LEN],
                },
            }],
        };
        let block = Superblock {
            required_features: 0,
            compat_features: 0,
            container_uuid: [1; 16],
            app_id: [0; APP_ID_LEN],
            generation: 1,
            key_epoch: 1,
            clean: true,
            key_slots: slots,
            wal_extent: None,
            toc_map: TocMap::default(),
        };
        let encoded = block.encode(&key).unwrap();
        // The params area: name, salt, then the three costs.
        let params = &encoded.page[96 + 68..96 + 132];
        assert_eq!(&params[..13], b"pbkdf2-sha256");
        assert_eq!(&params[16..32], &[6; SALT_LEN]);
        assert_eq!(&params[32..44], &[7, 0, 0, 0, 8, 0, 0, 0, 9, 0, 0, 0]);
        assert!(params[44..].iter().all(|&b| b == 0));
        let back = Superblock::decode(&encoded.page, |_| unreachable!()).unwrap();
        assert_eq!(
            back.key_slots.infos()[0].kind,
            SlotKind::Password { kdf: other }
        );
        // Its KDF is not registered, so a password cannot open it.
        assert!(matches!(
            back.key_slots
                .unlock(&request(&[Credential::Password("pw")])),
            Err(Error::KdfUnavailable { .. })
        ));
        // Parameters Argon2 refuses are noted, not fatal: another slot
        // still unlocks.
        let mut slots = KeySlots::from_specs(
            &key,
            &[KeySpec::password_with("pw", KdfParams::INSECURE_FAST)],
            &KDFS,
        )
        .unwrap();
        if let KeySlots::Locked { slots, .. } = &mut slots {
            slots.insert(
                0,
                LockedSlot {
                    id: SlotId::new(9).unwrap(),
                    wrapped: [0; WRAPPED_LEN],
                    detail: LockedSlotDetail::Password {
                        kdf: KdfParams::new(0, 0, 0),
                        salt: [0; SALT_LEN],
                    },
                },
            );
        }
        let unlocked = slots
            .unlock(&request(&[Credential::Password("pw")]))
            .unwrap();
        assert_eq!(unlocked.slot, SlotId::new(1));
        assert!(matches!(
            slots.unlock(&request(&[Credential::Password("nope")])),
            Err(Error::Kdf { .. })
        ));
    }

    #[test]
    fn slot_kind_debug_is_readable() {
        let text = SlotKind::Custom {
            tag: SlotTag::new("t"),
            metadata: b"challenge:laptop".to_vec(),
        };
        assert_eq!(
            format!("{text:?}"),
            r#"Custom { tag: SlotTag("t"), metadata: "challenge:laptop" }"#
        );
        let binary = SlotKind::Custom {
            tag: SlotTag::new("t"),
            metadata: vec![0, 255],
        };
        assert!(format!("{binary:?}").contains("0x00ff"));
    }
}
