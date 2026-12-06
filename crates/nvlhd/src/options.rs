//! [`Options`]: how to create or open a container, and the plaintext
//! [`Header`] readable without a key.

use std::path::Path;

use zeroize::Zeroizing;

use crate::container::Container;
use crate::error::{Error, Result};
use crate::ids::{AppId, SlotTag};
use crate::lock::LockStrategy;
use crate::page_crypto::KEY_LEN;
use crate::pages::{IoProfile, SyncMode, WalLocation};
use crate::superblock::{
    CustomResolver, KdfParams, KeySlot, KeySpec, SlotId, SlotInfo, SlotKind, Unlock,
};

/// Whether a container opens for writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    #[default]
    ReadWrite,
    ReadOnly,
    /// For writing when the file and its folder allow it, else read-only
    /// ([`Container::is_writable`] says which).
    ReadWriteOrReadOnly,
}

/// How to create or open a container, in the style of
/// [`std::fs::OpenOptions`]:
///
/// ```no_run
/// use nvlhd::{AppId, Container};
/// # fn main() -> nvlhd::Result<()> {
/// const APP: AppId = AppId::new("MY-APP-V1");
/// let c = Container::options().password("hunter2").app_id(APP).create("a.nvlhd")?;
/// # drop(c);
/// let c = Container::options().password("hunter2").app_id(APP).open("a.nvlhd")?;
/// # Ok(()) }
/// ```
///
/// Without credentials, a container is created unprotected and opened as
/// one. Settings that only apply to one of creating and opening are
/// ignored by the other.
#[derive(Clone)]
pub struct Options<'a> {
    pub(crate) credentials: Credentials<'a>,
    pub(crate) app_id: Option<AppId>,
    pub(crate) access: Access,
    pub(crate) incomplete: bool,
    pub(crate) sync: SyncMode,
    pub(crate) io: IoProfile,
    pub(crate) lock: Option<LockStrategy>,
    pub(crate) wal: Option<WalLocation>,
}

#[derive(Clone)]
pub(crate) enum Credentials<'a> {
    None,
    Key(KeySpec<'a>),
    Resolve {
        slot: Option<SlotId>,
        resolve: CustomResolver<'a>,
    },
    Existing {
        vault_key: Zeroizing<[u8; KEY_LEN]>,
        slot: KeySlot,
    },
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Options<'a> {
    pub fn new() -> Self {
        Self {
            credentials: Credentials::None,
            app_id: None,
            access: Access::ReadWrite,
            incomplete: false,
            sync: SyncMode::Normal,
            io: IoProfile::Local,
            lock: None,
            wal: None,
        }
    }

    /// Create: protect the key with this password (default [`KdfParams`]).
    /// Open: unlock with it.
    pub fn password(self, password: &'a str) -> Self {
        self.key(KeySpec::password(password))
    }

    /// Create: protect the key with this slot. Open: unlock with what it
    /// holds (a password, a raw key, or the key of the custom slots with
    /// its tag).
    pub fn key(mut self, spec: KeySpec<'a>) -> Self {
        self.credentials = Credentials::Key(spec);
        self
    }

    /// Open: unlock a custom key slot by asking `resolve` for its key, e.g.
    /// from a security key; see [`Self::only_slot`].
    pub fn resolve_custom(mut self, resolve: CustomResolver<'a>) -> Self {
        self.credentials = Credentials::Resolve {
            slot: None,
            resolve,
        };
        self
    }

    /// Open, with [`Self::resolve_custom`]: offer only this slot.
    pub fn only_slot(mut self, id: SlotId) -> Self {
        if let Credentials::Resolve { slot, .. } = &mut self.credentials {
            *slot = Some(id);
        }
        self
    }

    /// Create: use this vault key and key slot instead of fresh ones, e.g.
    /// carried over from another store. An unprotected slot must hold
    /// `vault_key`; a protected one must wrap it.
    pub fn existing_key(mut self, vault_key: Zeroizing<[u8; KEY_LEN]>, slot: KeySlot) -> Self {
        self.credentials = Credentials::Existing { vault_key, slot };
        self
    }

    /// Create: the application id to record ([`AppId::GENERIC`] if unset).
    /// Open: refuse a container with another one ([`Error::AppIdMismatch`]),
    /// before any key derivation.
    pub fn app_id(mut self, app_id: AppId) -> Self {
        self.app_id = Some(app_id);
        self
    }

    /// Open: whether to open for writing (default [`Access::ReadWrite`]).
    pub fn access(mut self, access: Access) -> Self {
        self.access = access;
        self
    }

    /// Open: read-only, the same as `access(Access::ReadOnly)`.
    pub fn read_only(self) -> Self {
        self.access(Access::ReadOnly)
    }

    /// Create: mark the container incomplete (a conversion in progress)
    /// until [`Container::mark_complete`]. Open: accept an incomplete
    /// container, which is otherwise refused with [`Error::Incomplete`].
    pub fn incomplete(mut self) -> Self {
        self.incomplete = true;
        self
    }

    pub fn sync(mut self, sync: SyncMode) -> Self {
        self.sync = sync;
        self
    }

    /// I/O tuning: [`IoProfile::Network`] for SMB/NFS/FUSE drives, which
    /// also defaults the lock to a lock file and the write-ahead log to
    /// embedded.
    pub fn io(mut self, io: IoProfile) -> Self {
        self.io = io;
        self
    }

    /// How exclusive access is enforced (default: [`LockStrategy::OsLock`],
    /// or [`LockStrategy::LockFile`] with [`IoProfile::Network`]).
    pub fn lock(mut self, lock: LockStrategy) -> Self {
        self.lock = Some(lock);
        self
    }

    /// Where the write-ahead log lives while open for writing. Default:
    /// embedded with [`IoProfile::Network`] or when the container already
    /// has an embedded log, else a sidecar file.
    pub fn wal(mut self, wal: WalLocation) -> Self {
        self.wal = Some(wal);
        self
    }

    /// Creates a new container at `path`, which must not exist.
    pub fn create(&self, path: impl AsRef<Path>) -> Result<Container> {
        Container::create_with(path.as_ref(), self)
    }

    /// Opens the container at `path`.
    pub fn open(&self, path: impl AsRef<Path>) -> Result<Container> {
        let path = path.as_ref();
        match self.access {
            Access::ReadWrite => Container::open_with(path, self, true),
            Access::ReadOnly => Container::open_with(path, self, false),
            Access::ReadWriteOrReadOnly => match Container::open_with(path, self, true) {
                Err(error) if error.is_read_only() => Container::open_with(path, self, false),
                result => result,
            },
        }
    }

    pub(crate) fn unlock(&self) -> Result<Unlock<'_>> {
        Ok(match &self.credentials {
            Credentials::None => Unlock::None,
            Credentials::Key(spec) => Unlock::from(spec),
            Credentials::Resolve { slot, resolve } => Unlock::Resolve {
                slot: *slot,
                resolve: *resolve,
            },
            Credentials::Existing { .. } => {
                return Err(Error::Invalid(
                    "an existing key is for creating a container",
                ));
            }
        })
    }

    pub(crate) fn lock_strategy(&self) -> LockStrategy {
        self.lock.unwrap_or(match self.io {
            IoProfile::Local => LockStrategy::OsLock,
            IoProfile::Network => LockStrategy::LockFile,
        })
    }

    pub(crate) fn wal_location(&self, has_embedded: bool) -> WalLocation {
        self.wal
            .unwrap_or(if has_embedded || self.io == IoProfile::Network {
                WalLocation::Embedded
            } else {
                WalLocation::Sidecar
            })
    }
}

impl std::fmt::Debug for Options<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let credentials = match &self.credentials {
            Credentials::None => "none".to_owned(),
            Credentials::Key(spec) => format!("{spec:?}"),
            Credentials::Resolve { slot, .. } => format!("resolve custom (slot {slot:?})"),
            Credentials::Existing { slot, .. } => format!("existing {slot:?}"),
        };
        f.debug_struct("Options")
            .field("credentials", &credentials)
            .field("app_id", &self.app_id)
            .field("access", &self.access)
            .field("incomplete", &self.incomplete)
            .field("sync", &self.sync)
            .field("io", &self.io)
            .field("lock", &self.lock)
            .field("wal", &self.wal)
            .finish()
    }
}

/// What the plaintext superblock says, readable without a key
/// ([`Container::peek`]) and from an open container
/// ([`ReadOps::header`](crate::ReadOps::header)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub app_id: AppId,
    /// Every key slot: one [`SlotKind::Open`] slot when unprotected.
    pub slots: Vec<SlotInfo>,
    /// A conversion has not finished writing the container.
    pub incomplete: bool,
    /// The container was closed cleanly (no recovery needed on open).
    pub clean: bool,
}

impl Header {
    /// Whether opening needs credentials.
    pub fn is_protected(&self) -> bool {
        !matches!(
            self.slots.as_slice(),
            [SlotInfo {
                kind: SlotKind::Open,
                ..
            }]
        )
    }

    /// Whether a password slot exists.
    pub fn has_password(&self) -> bool {
        self.password_kdf().is_some()
    }

    /// The key derivation parameters of the first password slot.
    pub fn password_kdf(&self) -> Option<KdfParams> {
        self.slots.iter().find_map(|slot| match slot.kind {
            SlotKind::Password { kdf } => Some(kdf),
            _ => None,
        })
    }

    /// The slots with this tag (raw-key and custom slots).
    pub fn slots_tagged(&self, tag: SlotTag) -> impl Iterator<Item = &SlotInfo> {
        self.slots.iter().filter(move |slot| match &slot.kind {
            SlotKind::RawKey { tag: have } | SlotKind::Custom { tag: have, .. } => *have == tag,
            _ => false,
        })
    }
}
