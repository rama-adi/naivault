//! Creating, opening, inspecting and closing a container.
//!
//! Every create and open goes through [`Container::options`], an [`Options`]
//! builder that ends in [`create`](Options::create), [`open`](Options::open) or
//! [`open_or_create`](Options::open_or_create). Each takes a path or any other
//! storage (see [`storage`](super::storage)).
//!
//! Credentials work in both directions where they can:
//!
//! - Create and open: [`password`](Options::password),
//!   [`recovery_key`](Options::recovery_key), [`raw_key`](Options::raw_key)
//!   and [`enroll`](Options::enroll). On create, each adds a key slot. On
//!   open, they are tried in the order you give them.
//! - Create only: [`protect`](Options::protect),
//!   [`unprotected`](Options::unprotected) and
//!   [`existing_key`](Options::existing_key).
//! - Open only: [`unlock_with`](Options::unlock_with),
//!   [`slot`](Options::slot), [`read_only`](Options::read_only) and
//!   non-writable [`access`](Options::access).
//!
//! Passing a create-only setting to `open`, or an open-only setting to
//! `create`, returns [`Error::Invalid`] instead of being ignored.
//!
//! # Create
//!
//! ```rust,no_run
//! use nvlhd::prelude::*;
//! use nvlhd::{KdfParams, RecoveryKey};
//!
//! // Two slots, either unlocks: a password (Argon2id, KdfParams::DEFAULT) and a
//! // recovery key to show the user once.
//! let recovery = RecoveryKey::generate();
//! let c = Container::options()
//!     .password("correct horse battery staple")
//!     .recovery_key(&recovery)
//!     .create("vault.nvlhd")?;
//! println!("your recovery key: {recovery}");
//!
//! // Unprotected on purpose: the pages are still encrypted, but the key is in
//! // the file, so anyone with the file can read it.
//! let scratch = Container::options().unprotected().create("scratch.nvlhd")?;
//!
//! // Password slots with other Argon2id costs (memory in KiB, passes, lanes).
//! let tuned = Container::options()
//!     .password("correct horse battery staple")
//!     .kdf(KdfParams::new(256 * 1024, 4, 1))
//!     .create("tuned.nvlhd")?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! `create` fails if the storage already holds a container. If you pass no
//! credentials and do not call `.unprotected()`, it returns
//! [`Error::CredentialsRequired`]. An unprotected container's page tags catch
//! accidental corruption, not tampering.
//!
//! [`open_or_create`](Options::open_or_create) opens the container or creates
//! it when there is none ([`Container::is_new`] says which). With
//! [`migrations`](Options::migrations) it is the one call most applications make
//! at startup (see [`app_tables`](super::app_tables)).
//!
//! [`incomplete`](Options::incomplete) marks a new container as unfinished,
//! such as during a conversion from another store. Opening it fails with
//! [`Error::Incomplete`] unless you also pass `.incomplete()`. Call
//! [`Container::mark_complete`] once the conversion finishes.
//!
//! If you already hold a vault key and [`KeySlot`], pass them to
//! [`existing_key`](Options::existing_key) on create.
//!
//! # Application ids
//!
//! If your application adds its own tables, settings, key-slot types or stream
//! conventions, set an [`AppId`] with [`app_id`](Options::app_id) on both
//! create and open. Opening another application's container then fails with
//! [`Error::AppIdMismatch`] before any key derivation runs. Generic tools that
//! omit `app_id` (`peek`, `check`, `compact`, `repair`) still accept the file.
//!
//! ```rust
//! use nvlhd::prelude::*;
//! use nvlhd::{AppId, MemoryStorage};
//!
//! const PHOTOS: AppId = AppId::new("ACME-PHOTOS-V1");
//!
//! let storage = MemoryStorage::new();
//! Container::options().unprotected().app_id(PHOTOS).create(storage.clone())?.close()?;
//!
//! let other = Container::options().app_id(AppId::new("ACME-NOTES-V1")).open(storage.clone());
//! assert!(matches!(other, Err(nvlhd::Error::AppIdMismatch { .. })));
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! # Peek before unlocking
//!
//! [`Container::peek`] reads the plaintext superblock into a [`Header`]: the app
//! id, whether the last close was clean, and every key slot. Use it to decide
//! what to prompt for.
//!
//! ```rust,no_run
//! use nvlhd::Container;
//! use nvlhd::SlotTag;
//!
//! const FIDO2: SlotTag = SlotTag::new("fido2-hmac-v1");
//!
//! // False for a missing file or one that is not a container; true for a
//! // container even if damaged or newer, which `peek` and `open` then refuse.
//! if Container::is_container("vault.nvlhd")? {
//!     let header = Container::peek("vault.nvlhd")?;
//!     let ask_password = header.has_password();
//!     let offer_recovery = header.has_recovery_key();
//!     let tokens: Vec<_> = header.custom_slots(FIDO2).collect();
//! }
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! # Open
//!
//! ```rust,no_run
//! use nvlhd::prelude::*;
//! use nvlhd::{Access, IoProfile};
//!
//! let pw = "correct horse battery staple";
//! let c = Container::options().password(pw).open("vault.nvlhd")?;
//!
//! // Every write returns Error::ReadOnly.
//! let ro = Container::options().password(pw).read_only().open("vault.nvlhd")?;
//!
//! // Writable if the file and folder allow it, else read-only (`is_writable`).
//! let either = Container::options()
//!     .password(pw)
//!     .access(Access::ReadWriteOrReadOnly)
//!     .open("vault.nvlhd")?;
//!
//! // SMB, NFS or FUSE: embedded write-ahead log, lock file, contiguous reads.
//! let nas = Container::options().password(pw).io(IoProfile::Network).open("vault.nvlhd")?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Which credential error you get tells you what to do next:
//!
//! | Situation | Error |
//! | --- | --- |
//! | Unprotected container, credentials given | [`Error::NotProtected`] |
//! | Protected container, no credentials | [`Error::CredentialsRequired`] |
//! | No slot of that kind (a password for a token-only container) | [`Error::NoMatchingSlot`] |
//! | A slot of that kind, wrong credential | [`Error::WrongKey`] |
//! | A password slot costlier than [`max_kdf`](Options::max_kdf) | [`Error::KdfTooExpensive`] |
//!
//! The [`max_kdf`](Options::max_kdf) ceiling ([`KdfParams::DEFAULT_MAX`] for
//! Argon2id) stops a hostile file from stalling open. Slots above the ceiling
//! are refused instead of derived.
//!
//! On Apple platforms pass [`sync(SyncMode::Full)`](Options::sync) for
//! `F_FULLFSYNC`; plain `fsync` there does not survive power loss.
//!
//! # Locking
//!
//! A writable open takes an exclusive lock and a read-only open takes a shared
//! lock, so several processes can read while none writes.
//!
//! Within one process, a file can only be open through one [`Container`] at a
//! time; a second open returns [`Error::Locked`]. (For [`MemoryStorage`],
//! multiple read-only opens across clones are allowed.) Pass
//! [`lock_timeout`](Options::lock_timeout) to wait for the other handle
//! instead. To share one open container across threads, use
//! [`Container::reader`] or [`Shared`] (see [`threads`](super::threads)).
//!
//! # Close
//!
//! [`Container::close`] truncates trailing free space, marks the superblock
//! clean so the next open skips free-list reconciliation, and returns any I/O
//! error. `Drop` also closes the container, but discards errors.
//!
//! If a [`Reader`] is still alive, `close` flushes and closes the index, leaves
//! the file unclean as after a crash, and returns [`Error::ReadersOpen`]. The
//! next writable open recovers it. Idle readers in a [`ReadPool`] or [`Shared`]
//! are closed automatically, and [`Shared::close`] waits for active reads so it
//! always closes cleanly. A [`StreamReader`] does not block a clean close,
//! though it keeps the underlying file open until dropped.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
