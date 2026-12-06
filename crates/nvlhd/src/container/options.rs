//! [`Options`]: how to create or open a container, and the plaintext
//! [`Header`] readable without a key.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::container::{Container, Migration};
use crate::crypto::kdf::{KdfParams, PasswordKdf, PasswordKdfs};
use crate::crypto::keys::{Enroller, Kek, RecoveryKey, Unlocker};
use crate::crypto::page_crypto::KEY_LEN;
use crate::error::{Error, Result};
use crate::format::codec::StreamCodec;
use crate::format::superblock::{
    Credential, CustomSlotRef, KeySlot, KeySpec, SlotId, SlotInfo, SlotKind, UnlockRequest,
};
use crate::ids::{AppId, IdGenerator, SlotTag, UuidV7};
use crate::time::{Clock, SystemClock};
use crate::pages::{IoProfile, SyncMode, WalLocation};
use crate::storage::{IntoStorage, Storage};

/// Whether a container opens for writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Access {
    /// For writing. Fails if the file or its folder cannot be written.
    #[default]
    ReadWrite,
    /// Read-only: every write returns [`Error::ReadOnly`].
    ReadOnly,
    /// For writing when the file and its folder allow it, else read-only
    /// ([`Container::is_writable`] says which): a storage that refuses to
    /// open the main part for writing with
    /// [`PermissionDenied`](std::io::ErrorKind::PermissionDenied) or
    /// [`ReadOnlyFilesystem`](std::io::ErrorKind::ReadOnlyFilesystem)
    /// opens read-only.
    ReadWriteOrReadOnly,
}

/// How to create or open a container, in the style of
/// [`std::fs::OpenOptions`].
///
/// ```no_run
/// use nvlhd::{AppId, Container, Migration, RecoveryKey};
/// # fn main() -> nvlhd::Result<()> {
/// const APP: AppId = AppId::new("MY-APP-V1");
/// const MIGRATIONS: &[Migration] = &[Migration::new("albums table", |tx| {
///     tx.raw_execute_batch("CREATE TABLE albums (id TEXT PRIMARY KEY, title TEXT)")
/// })];
///
/// let recovery = RecoveryKey::generate(); // show it to the user once
/// let c = Container::options()
///     .password("hunter2")      // creating: a password slot; opening: try it
///     .recovery_key(&recovery)  // creating: a recovery slot; opening: try it
///     .app_id(APP)
///     .migrations(MIGRATIONS)
///     .open_or_create("photos.nvlhd")?;
/// # Ok(()) }
/// ```
///
/// Credentials work both ways where they can: [`Self::password`],
/// [`Self::recovery_key`], [`Self::raw_key`] and [`Self::enroll`] each add
/// a key slot when creating and are tried, in the order given, when
/// opening. [`Self::protect`] only creates; [`Self::unlock_with`] and
/// [`Self::slot`] only open. A setting that cannot apply to what
/// [`Self::create`] or [`Self::open`] does is an [`Error::Invalid`], never
/// silently ignored.
///
/// Creating without any protection needs [`Self::unprotected`]: forgetting
/// the password is [`Error::CredentialsRequired`], not a readable file.
#[derive(Clone)]
#[must_use = "options do nothing until `.create()`, `.open()` or `.open_or_create()`"]
pub struct Options<'a> {
    protect: Vec<Protect<'a>>,
    pub(crate) credentials: Vec<Credential<'a>>,
    kdf: KdfParams,
    /// Argon2id and what [`Self::password_kdf`] registered.
    pub(crate) password_kdfs: PasswordKdfs,
    unprotected: bool,
    existing: Option<(Zeroizing<[u8; KEY_LEN]>, KeySlot)>,
    pub(crate) only_slot: Option<SlotId>,
    /// Ceilings set with [`Self::max_kdf`], at most one per algorithm.
    max_kdf: Vec<KdfParams>,
    pub(crate) upgrade_kdf: Option<KdfParams>,
    pub(crate) app_id: Option<AppId>,
    access: Access,
    pub(crate) incomplete: bool,
    pub(crate) sync: SyncMode,
    pub(crate) io: IoProfile,
    pub(crate) lock_timeout: Duration,
    wal: Option<WalLocation>,
    pub(crate) migrations: &'a [Migration],
    /// Custom stream codecs, in the order given.
    pub(crate) codecs: Vec<Arc<dyn StreamCodec>>,
    /// Opens with this vault key instead of unlocking a slot (reopening
    /// after [`Container::rekey`]).
    pub(crate) known_key: Option<Zeroizing<[u8; KEY_LEN]>>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) ids: Arc<dyn IdGenerator>,
    /// The first setting only opening uses, for refusing it on create.
    open_only: Option<&'static str>,
    /// The first setting only creating uses, for refusing it on open.
    create_only: Option<&'static str>,
}

/// One key slot to make when creating.
#[derive(Clone, Copy)]
pub(crate) enum Protect<'a> {
    Spec(KeySpec<'a>),
    /// A password, with the options' [`KdfParams`].
    Password(&'a str),
    Enroll(&'a dyn Enroller),
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Options<'a> {
    /// No credentials, the default settings; the same as
    /// [`Container::options`].
    pub fn new() -> Self {
        Self {
            protect: Vec::new(),
            credentials: Vec::new(),
            kdf: KdfParams::DEFAULT,
            password_kdfs: PasswordKdfs::default(),
            unprotected: false,
            existing: None,
            only_slot: None,
            max_kdf: Vec::new(),
            upgrade_kdf: None,
            app_id: None,
            access: Access::ReadWrite,
            incomplete: false,
            sync: SyncMode::Normal,
            io: IoProfile::Local,
            lock_timeout: Duration::ZERO,
            wal: None,
            migrations: &[],
            codecs: Vec::new(),
            known_key: None,
            clock: Arc::new(SystemClock),
            ids: Arc::new(UuidV7),
            open_only: None,
            create_only: None,
        }
    }

    fn opening(mut self, what: &'static str) -> Self {
        self.open_only.get_or_insert(what);
        self
    }

    fn creating(mut self, what: &'static str) -> Self {
        self.create_only.get_or_insert(what);
        self
    }

    // ---- credentials --------------------------------------------------

    /// Create: a password slot (with [`Self::kdf`]). Open: try this
    /// password.
    pub fn password(mut self, password: &'a str) -> Self {
        self.protect.push(Protect::Password(password));
        self.credentials.push(Credential::Password(password));
        self
    }

    /// Create: a recovery key slot. Open: try this recovery key.
    pub fn recovery_key(mut self, key: &'a RecoveryKey) -> Self {
        self.protect.push(Protect::Spec(KeySpec::recovery(key)));
        self.credentials.push(Credential::RawKey {
            kek: key.kek(),
            tag: Some(SlotTag::RECOVERY),
        });
        self
    }

    /// Create: a raw-key slot tagged `tag`. Open: try this key on the
    /// raw-key slots tagged `tag`.
    pub fn raw_key(mut self, kek: &'a Kek, tag: SlotTag) -> Self {
        self.protect.push(Protect::Spec(KeySpec::raw_key(kek, tag)));
        self.credentials.push(Credential::RawKey {
            kek,
            tag: Some(tag),
        });
        self
    }

    /// Create: a custom slot from [`Enroller::enroll`]. Open: unlock with
    /// it, like [`Self::unlock_with`].
    pub fn enroll(mut self, enroller: &'a dyn Enroller) -> Self {
        self.protect.push(Protect::Enroll(enroller));
        self.credentials.push(Credential::Unlocker(enroller));
        self
    }

    /// Create only: a key slot for `spec`, for what the shortcuts above do
    /// not cover (a custom slot with a key you already derived, a password
    /// with its own [`KdfParams`]).
    pub fn protect(mut self, spec: KeySpec<'a>) -> Self {
        self.protect.push(Protect::Spec(spec));
        self.creating("protect")
    }

    /// Open only: try `unlocker` on the custom slots with its tag. See
    /// [`Unlocker`] and [`unlock_fn`](crate::unlock_fn).
    pub fn unlock_with(mut self, unlocker: &'a dyn Unlocker) -> Self {
        self.credentials.push(Credential::Unlocker(unlocker));
        self.opening("unlock_with")
    }

    /// Open only: try only key slot `id`, e.g. the one the user picked
    /// from [`Header::slots`]. A missing slot is
    /// [`Error::NotFound`]`(`[`Entity::KeySlot`](crate::Entity::KeySlot)`)`.
    pub fn slot(mut self, id: SlotId) -> Self {
        self.only_slot = Some(id);
        self.opening("slot")
    }

    /// Create: the key derivation of [`Self::password`] slots (default
    /// [`KdfParams::DEFAULT`], Argon2id). Parameters of another algorithm
    /// need its [`Self::password_kdf`]; without it, creating is
    /// [`Error::Invalid`].
    pub fn kdf(mut self, kdf: KdfParams) -> Self {
        self.kdf = kdf;
        self
    }

    /// Registers a password key derivation function besides the built-in
    /// [`Argon2id`](crate::Argon2id) (or in its place, given the same
    /// name). Create: slots can use it through [`Self::kdf`] or
    /// [`KeySpec::password_with`]. Open: password slots it made can be
    /// opened; a slot whose KDF is not registered is
    /// [`Error::KdfUnavailable`]. The container keeps it for the key slot
    /// methods ([`Container::add_key_slot`] and friends) and
    /// [`Self::upgrade_kdf`].
    ///
    /// Register an `Arc` to share one implementation between several
    /// options.
    pub fn password_kdf(mut self, kdf: impl PasswordKdf + 'static) -> Self {
        self.password_kdfs.register(Arc::new(kdf));
        self
    }

    /// Create only: no protection at all. Anyone with the file can read
    /// it. Without this, creating with no key slot is
    /// [`Error::CredentialsRequired`].
    pub fn unprotected(mut self) -> Self {
        self.unprotected = true;
        self.creating("unprotected")
    }

    /// Create only: use this vault key and key slot instead of fresh ones,
    /// e.g. carried over from another store. An unprotected slot must hold
    /// `vault_key`; a protected one must wrap it.
    pub fn existing_key(mut self, vault_key: Zeroizing<[u8; KEY_LEN]>, slot: KeySlot) -> Self {
        self.existing = Some((vault_key, slot));
        self.creating("existing_key")
    }

    /// Open: refuse password slots of `max`'s algorithm that ask for more
    /// than `max` with [`Error::KdfTooExpensive`] instead of deriving
    /// them, so a hostile file cannot hang the open or exhaust memory.
    ///
    /// Each algorithm has its own ceiling: the last one set here for it,
    /// else its KDF's [`default_max`](crate::PasswordKdf::default_max)
    /// ([`KdfParams::DEFAULT_MAX`] for Argon2id). An algorithm with
    /// neither has no ceiling.
    pub fn max_kdf(mut self, max: KdfParams) -> Self {
        self.max_kdf.retain(|have| have.algorithm != max.algorithm);
        self.max_kdf.push(max);
        self
    }

    /// Open: when a password unlocks a slot with weaker parameters than
    /// `target`, or made with another algorithm, rewrap that slot with
    /// `target` (same id, one superblock write). Read-only opens leave it
    /// alone. `target`'s algorithm must be registered
    /// ([`Self::password_kdf`]), else opening is [`Error::Invalid`].
    pub fn upgrade_kdf(mut self, target: KdfParams) -> Self {
        self.upgrade_kdf = Some(target);
        self
    }

    // ---- everything else ------------------------------------------------

    /// Create: the application id to record ([`AppId::GENERIC`] if unset).
    /// Open: refuse a container with another one ([`Error::AppIdMismatch`]),
    /// before any key derivation.
    pub fn app_id(mut self, app_id: AppId) -> Self {
        self.app_id = Some(app_id);
        self
    }

    /// The application's schema migrations, run after creating or opening:
    /// see [`Container::migrate`]. A read-only open of a container that
    /// needs them is [`Error::SchemaTooOld`].
    pub fn migrations(mut self, migrations: &'a [Migration]) -> Self {
        self.migrations = migrations;
        self
    }

    /// A custom stream codec, to write and read streams and metadata with
    /// [`Codec::Custom`](crate::Codec::Custom)`(codec.name())`. Add one
    /// call per codec. Every [`Reader`](crate::Reader),
    /// [`ReadPool`](crate::ReadPool) and
    /// [`StreamReader`](crate::StreamReader) of the container uses it.
    ///
    /// Without it, data in that codec still copies, compacts, backs up and
    /// checks; decoding it fails with [`Error::CodecUnavailable`]. Creating
    /// or opening with an invalid name (see
    /// [`StreamCodec::name`](crate::StreamCodec::name)), or two codecs of
    /// one name, is [`Error::Invalid`].
    pub fn codec(mut self, codec: Arc<dyn StreamCodec>) -> Self {
        self.codecs.push(codec);
        self
    }

    /// Open only: whether to open for writing (default
    /// [`Access::ReadWrite`]).
    pub fn access(mut self, access: Access) -> Self {
        self.access = access;
        if access == Access::ReadWrite {
            self
        } else {
            self.opening("read-only access")
        }
    }

    /// Open only: read-only, the same as `access(Access::ReadOnly)`.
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

    /// When writes reach the disk (default [`SyncMode::Normal`]).
    pub fn sync(mut self, sync: SyncMode) -> Self {
        self.sync = sync;
        self
    }

    /// I/O tuning: [`IoProfile::Network`] for SMB/NFS/FUSE drives, which
    /// also defaults the write-ahead log to embedded, and a path given to
    /// [`Self::create`] or [`Self::open`] to a
    /// [`FileStorage`](crate::FileStorage) that locks with
    /// [`LockStrategy::LockFile`](crate::LockStrategy::LockFile). How a
    /// [`FileStorage`](crate::FileStorage) passed in locks is its own
    /// setting ([`FileStorage::lock`](crate::FileStorage::lock)).
    pub fn io(mut self, io: IoProfile) -> Self {
        self.io = io;
        self
    }

    /// How long to wait for another handle to close the container before
    /// giving up with [`Error::Locked`] (default: not at all). The storage
    /// is asked again every 50 ms while its [`Storage::lock`] reports
    /// [`WouldBlock`](std::io::ErrorKind::WouldBlock).
    pub fn lock_timeout(mut self, wait: Duration) -> Self {
        self.lock_timeout = wait;
        self
    }

    /// Where the write-ahead log lives while open for writing. Default:
    /// embedded with [`IoProfile::Network`], when the container already
    /// has an embedded log, or when the storage holds no
    /// [`Part::Wal`](crate::Part::Wal); else a sidecar part (for a path, a
    /// `-wal` file next to it). [`WalLocation::Sidecar`] on storage without
    /// that part is [`Error::Invalid`].
    pub fn wal(mut self, wal: WalLocation) -> Self {
        self.wal = Some(wal);
        self
    }

    /// The [`Clock`] for `created_at` and `written_at` when a write gives
    /// none. Default: [`SystemClock`]. Not stored in the container: give
    /// it again on every open.
    ///
    /// ```
    /// use nvlhd::{Container, ManualClock, MemoryStorage, ReadOps, Timestamp};
    /// let clock = ManualClock::new(Timestamp::from_unix_secs(1_700_000_000));
    /// let mut c = Container::options()
    ///     .unprotected()
    ///     .clock(clock.clone())
    ///     .create(MemoryStorage::new())?;
    /// let id = c.write(|tx| tx.create_object("note"))?;
    /// assert_eq!(c.object(&id)?.unwrap().created_at, Timestamp::from_unix_secs(1_700_000_000));
    /// # Ok::<(), nvlhd::Error>(())
    /// ```
    pub fn clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// The [`IdGenerator`] for objects, tags and collections created
    /// without an id. Default: [`UuidV7`]. Not stored in the container:
    /// give it again on every open.
    pub fn ids(mut self, ids: impl IdGenerator + 'static) -> Self {
        self.ids = Arc::new(ids);
        self
    }

    // ---- terminals ------------------------------------------------------

    /// Creates a new container in `storage`: a path (which must not
    /// exist), a [`Storage`] such as [`MemoryStorage`](crate::MemoryStorage),
    /// or any other [`IntoStorage`].
    ///
    /// # Errors
    /// [`Error::CredentialsRequired`] without a key slot or
    /// [`Self::unprotected`]; [`Error::Invalid`] for a setting only
    /// opening uses; an I/O error if the container exists.
    pub fn create(&self, storage: impl IntoStorage) -> Result<Container> {
        if let Some(what) = self.open_only {
            return Err(Error::Invalid(open_only_message(what)));
        }
        self.create_unchecked(&storage.into_storage(self.io))
    }

    fn create_unchecked(&self, storage: &Arc<dyn Storage>) -> Result<Container> {
        let mut c = Container::create_with(storage, self)?;
        c.migrate(self.migrations)?;
        Ok(c)
    }

    /// Opens the container in `storage`: a path, a [`Storage`], or any
    /// other [`IntoStorage`].
    ///
    /// # Errors
    /// [`Error::Invalid`] for a setting only creating uses; see
    /// [`ErrorKind`](crate::ErrorKind) for the rest.
    pub fn open(&self, storage: impl IntoStorage) -> Result<Container> {
        if let Some(what) = self.create_only {
            return Err(Error::Invalid(create_only_message(what)));
        }
        self.open_unchecked(&storage.into_storage(self.io))
    }

    pub(crate) fn open_unchecked(&self, storage: &Arc<dyn Storage>) -> Result<Container> {
        let mut c = match self.access {
            Access::ReadWrite => Container::open_with(storage, self, true),
            Access::ReadOnly => Container::open_with(storage, self, false),
            Access::ReadWriteOrReadOnly => match Container::open_with(storage, self, true) {
                Err(error) if error.is_read_only() => Container::open_with(storage, self, false),
                result => result,
            },
        }?;
        c.migrate(self.migrations)?;
        Ok(c)
    }

    /// Opens the container in `storage`, or creates it if there is none;
    /// [`Container::is_new`] says which. Both kinds of settings apply.
    ///
    /// # Errors
    ///
    /// As for [`Self::open`] and [`Self::create`]; [`Error::Invalid`] if
    /// there is no container to open and a read-only open was asked for.
    pub fn open_or_create(&self, storage: impl IntoStorage) -> Result<Container> {
        let storage = storage.into_storage(self.io);
        match self.open_unchecked(&storage) {
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(what) = self.open_only.filter(|_| self.access != Access::ReadWrite) {
                    return Err(Error::Invalid(open_only_message(what)));
                }
                match self.create_unchecked(&storage) {
                    // Another process created it between the two calls.
                    Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        self.open_unchecked(&storage)
                    }
                    result => result,
                }
            }
            result => result,
        }
    }

    // ---- for the container ------------------------------------------------

    pub(crate) fn unlock_request(&self) -> UnlockRequest<'_, 'a> {
        UnlockRequest {
            credentials: &self.credentials,
            only_slot: self.only_slot,
            kdfs: &self.password_kdfs,
            max_kdf: &self.max_kdf,
        }
    }

    /// The vault key and key slots to create with.
    pub(crate) fn initial_keys(&self) -> Result<InitialKeys<'a>> {
        if let Some((vault_key, slot)) = &self.existing {
            if !self.protect.is_empty() || self.unprotected {
                return Err(Error::Invalid(
                    "existing_key brings its own key slot; drop the other protection",
                ));
            }
            return Ok(InitialKeys::Existing(vault_key.clone(), slot.clone()));
        }
        if self.unprotected {
            return if self.protect.is_empty() {
                Ok(InitialKeys::Unprotected)
            } else {
                Err(Error::Invalid(
                    "unprotected conflicts with the key slots given",
                ))
            };
        }
        if self.protect.is_empty() {
            return Err(Error::CredentialsRequired);
        }
        let mut enrolled = Vec::new();
        // New slots get ids 1, 2, … in order.
        for (id, protect) in (1..).zip(&self.protect) {
            if let Protect::Enroll(enroller) = protect {
                let tag = enroller.tag();
                let (kek, metadata) = enroller.enroll().map_err(|source| Error::Unlocker {
                    slot: SlotId::new(id).expect("non-zero"),
                    tag,
                    source,
                })?;
                enrolled.push((kek, tag, metadata));
            }
        }
        Ok(InitialKeys::Protected(
            self.protect.clone(),
            self.kdf,
            enrolled,
        ))
    }

    /// Where the log goes, for a container that `has_embedded` one already,
    /// in storage that `holds_wal` parts or not.
    pub(crate) fn wal_location(&self, has_embedded: bool, holds_wal: bool) -> Result<WalLocation> {
        match self.wal {
            Some(WalLocation::Sidecar) if !holds_wal => Err(Error::Invalid(
                "this storage holds no write-ahead log part; use WalLocation::Embedded",
            )),
            Some(wal) => Ok(wal),
            None if has_embedded || !holds_wal || self.io == IoProfile::Network => {
                Ok(WalLocation::Embedded)
            }
            None => Ok(WalLocation::Sidecar),
        }
    }
}

/// What a new container's keys come from.
pub(crate) enum InitialKeys<'a> {
    Unprotected,
    Existing(Zeroizing<[u8; KEY_LEN]>, KeySlot),
    /// Slots to make, the password KDF, and what the enrollers returned.
    Protected(Vec<Protect<'a>>, KdfParams, Vec<(Kek, SlotTag, Vec<u8>)>),
}

impl InitialKeys<'_> {
    /// The key slots wrapping `vault_key`.
    pub(crate) fn specs<R>(&self, build: impl FnOnce(&[KeySpec<'_>]) -> Result<R>) -> Result<R> {
        let Self::Protected(protect, kdf, enrolled) = self else {
            return build(&[]);
        };
        let mut enrolled = enrolled.iter();
        let specs: Vec<KeySpec<'_>> = protect
            .iter()
            .map(|protect| match *protect {
                Protect::Spec(spec) => spec,
                Protect::Password(password) => KeySpec::password_with(password, *kdf),
                Protect::Enroll(_) => {
                    let (kek, tag, metadata) = enrolled.next().expect("one per enroller");
                    KeySpec::custom(kek, *tag, metadata)
                }
            })
            .collect();
        build(&specs)
    }
}

fn open_only_message(what: &'static str) -> &'static str {
    match what {
        "unlock_with" => "unlock_with is for opening; create with enroll or protect",
        "slot" => "slot is for opening",
        _ => "a read-only container cannot be created",
    }
}

fn create_only_message(what: &'static str) -> &'static str {
    match what {
        "protect" => {
            "protect is for creating; open with password, recovery_key, raw_key or unlock_with"
        }
        "unprotected" => "unprotected is for creating",
        _ => "existing_key is for creating",
    }
}

impl fmt::Debug for Options<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Options")
            .field("protect", &self.protect.len())
            .field("credentials", &self.credentials)
            .field("kdf", &self.kdf)
            .field("password_kdfs", &self.password_kdfs)
            .field("unprotected", &self.unprotected)
            .field("only_slot", &self.only_slot)
            .field("app_id", &self.app_id)
            .field("access", &self.access)
            .field("incomplete", &self.incomplete)
            .field("migrations", &self.migrations.len())
            .field("codecs", &self.codecs)
            .field("sync", &self.sync)
            .field("io", &self.io)
            .field("lock_timeout", &self.lock_timeout)
            .field("wal", &self.wal)
            .field("clock", &self.clock)
            .field("ids", &self.ids)
            .finish_non_exhaustive()
    }
}

/// What the plaintext superblock says, readable without a key
/// ([`Container::peek`]) and from an open container
/// ([`ReadOps::header`](crate::ReadOps::header)). Use it to decide what to
/// ask the user for before opening.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Header {
    /// The application the container belongs to ([`AppId::GENERIC`] for none).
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
    #[must_use]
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
    #[must_use]
    pub fn has_password(&self) -> bool {
        self.password_kdf().is_some()
    }

    /// Whether a recovery key slot exists.
    #[must_use]
    pub fn has_recovery_key(&self) -> bool {
        self.slots_tagged(SlotTag::RECOVERY).next().is_some()
    }

    /// The key derivation parameters of the first password slot.
    #[must_use]
    pub fn password_kdf(&self) -> Option<KdfParams> {
        self.slots.iter().find_map(|slot| match slot.kind {
            SlotKind::Password { kdf } => Some(kdf),
            _ => None,
        })
    }

    /// The raw-key and custom slots tagged `tag`.
    pub fn slots_tagged(&self, tag: SlotTag) -> impl Iterator<Item = &SlotInfo> {
        self.slots.iter().filter(move |slot| match &slot.kind {
            SlotKind::RawKey { tag: have } | SlotKind::Custom { tag: have, .. } => *have == tag,
            _ => false,
        })
    }

    /// The custom slots tagged `tag`, as an [`Unlocker`] would see them:
    /// e.g. to list the enrolled security keys by their metadata.
    pub fn custom_slots(&self, tag: SlotTag) -> impl Iterator<Item = CustomSlotRef<'_>> {
        self.slots.iter().filter_map(move |slot| match &slot.kind {
            SlotKind::Custom {
                tag: have,
                metadata,
            } if *have == tag => Some(CustomSlotRef {
                id: slot.id,
                tag,
                metadata,
            }),
            _ => None,
        })
    }
}
