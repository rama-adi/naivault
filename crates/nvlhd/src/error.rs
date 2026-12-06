//! [`Error`], and [`ErrorKind`] for handling errors by category.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::crypto::kdf::KdfParams;
use crate::format::superblock::SlotId;
use crate::ids::{AppId, CodecName, KdfName, SlotTag};

/// A `Result` whose error is nvlhd's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error from code outside nvlhd: an [`Unlocker`](crate::Unlocker), a
/// migration or another callback.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Everything that can go wrong. Match on [`Error::kind`] to handle errors
/// by category ("ask for the password again", "not one of ours"), or on a
/// variant for the details.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The embedded index failed. Constraint violations nvlhd knows about
    /// arrive as [`Error::AlreadyExists`] instead.
    #[error("index error: {0}")]
    Db(#[from] rusqlite::Error),
    /// A file operation failed. Errors about a specific file name it.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    // ---- credentials --------------------------------------------------
    /// The credentials fit a key slot but unlocked none: a wrong password,
    /// raw key, recovery key or custom key.
    #[error("wrong password or key")]
    WrongKey,
    /// The container is protected and no credentials were given.
    #[error("this container needs a password or key to open")]
    CredentialsRequired,
    /// None of the credentials given is for a kind of key slot the
    /// container has, e.g. a password for a container that only a security
    /// key unlocks. [`Header::slots`](crate::Header::slots) says which
    /// kinds it has.
    #[error("none of the given credentials fits a key slot of this container")]
    NoMatchingSlot,
    /// Credentials were given for a container that has no protection.
    #[error("this container is not protected; open it without a password or key")]
    NotProtected,
    /// Text that is not a [`RecoveryKey`](crate::RecoveryKey): a wrong
    /// length, a character outside its alphabet or a failed checksum.
    #[error("not a valid recovery key (check for typos)")]
    InvalidRecoveryKey,
    /// A password slot asks for more memory or time than its algorithm's
    /// ceiling allows ([`Options::max_kdf`](crate::Options::max_kdf), else
    /// the KDF's [`default_max`](crate::PasswordKdf::default_max)): a
    /// hostile file, or one made on a much bigger machine.
    #[error("key slot {slot:?} needs a more expensive key derivation than allowed ({kdf:?})")]
    KdfTooExpensive {
        /// The slot that was refused.
        slot: SlotId,
        /// The parameters it asks for.
        kdf: KdfParams,
    },
    /// A password slot was made with a key derivation function that is
    /// not registered: register it with
    /// [`Options::password_kdf`](crate::Options::password_kdf). The
    /// password may well be right.
    #[error("key slot {slot:?} needs the password KDF {name:?}, which is not registered")]
    KdfUnavailable {
        /// The slot that could not be derived.
        slot: SlotId,
        /// The algorithm it names.
        name: KdfName,
    },
    /// An [`Unlocker`](crate::Unlocker) failed (not "skipped"): the security
    /// key returned an error, the keychain was unavailable.
    #[error("unlocking key slot {slot:?} ({tag}) failed: {source}")]
    Unlocker {
        /// The custom slot it was unlocking.
        slot: SlotId,
        /// The slot's tag, naming the kind of authenticator.
        tag: SlotTag,
        /// The unlocker's error.
        #[source]
        source: BoxError,
    },

    // ---- the file -----------------------------------------------------
    /// The file is not an NVLHD container: no valid superblock carries the
    /// format's magic.
    #[error("not an NVLHD container")]
    NotContainer,
    /// The container's app id is not the one
    /// [`Options::app_id`](crate::Options::app_id) asked for.
    #[error("container belongs to another application ({found}, expected {expected})")]
    AppIdMismatch {
        /// The app id the open asked for.
        expected: AppId,
        /// The app id the container has.
        found: AppId,
    },
    /// The container uses something this build does not support (named
    /// here): a newer format version, a required feature or key slot kind
    /// it does not know, or a limit of the format that was reached.
    #[error("unsupported NVLHD container: {0}")]
    Unsupported(&'static str),
    /// Data is encoded with a custom codec that is not registered: open
    /// the container with the codec of this name
    /// ([`Options::codec`](crate::Options::codec)) to decode it. Reads
    /// of the stored bytes ([`StreamRef::read_encoded`](crate::StreamRef::read_encoded),
    /// [`StreamRef::verify`](crate::StreamRef::verify)), checks, compaction
    /// and backups work without it.
    #[error("stream codec {0} is not registered with this container")]
    CodecUnavailable(CodecName),
    /// The container is damaged: a page or the superblock failed to
    /// authenticate, or its structure is inconsistent (described here).
    #[error("corrupt container: {0}")]
    Corrupt(String),
    /// The container's conversion has not finished. Open it with
    /// [`Options::incomplete`](crate::Options::incomplete) to resume it.
    #[error("the container is incomplete")]
    Incomplete,
    /// The container's application schema is newer than the migrations
    /// this build knows.
    #[error("application schema {found} is newer than this build supports ({supported})")]
    SchemaTooNew {
        /// The container's schema version.
        found: u32,
        /// How many migrations this build has.
        supported: u32,
    },
    /// The container needs migrations, but is open read-only.
    #[error(
        "application schema {found} needs migrating to {required}, but the container is read-only"
    )]
    SchemaTooOld {
        /// The container's schema version.
        found: u32,
        /// The version the migrations would bring it to.
        required: u32,
    },
    /// A migration the container already ran is not the one this build
    /// has at that position: migrations were reordered, renamed or removed
    /// after shipping.
    #[error("migration {version} is {found:?} in the container but {expected:?} in this build")]
    MigrationMismatch {
        /// The step's position in the migration list, from 0.
        version: u32,
        /// The step's name in this build.
        expected: String,
        /// The name the container recorded for it.
        found: String,
    },

    // ---- state ----------------------------------------------------------
    /// Another handle, in this or another process, has the container open.
    #[error("the container is already open")]
    Locked,
    /// A write on a container, [`Reader`](crate::Reader) or handle that
    /// is read-only.
    #[error("the container is open read-only")]
    ReadOnly,
    /// [`Container::close`](crate::Container::close) ran while a
    /// [`Reader`](crate::Reader) was still open. The file is left as after
    /// a crash: the next open recovers it.
    #[error("the container was closed while readers were still open")]
    ReadersOpen,
    /// A write or a key slot change named something that does not exist.
    #[error("{0} not found")]
    NotFound(Entity),
    /// An id given with `id(..)` is already taken.
    #[error("{0} already exists")]
    AlreadyExists(Entity),
    /// A progress callback asked a long operation to stop. What it already
    /// did is kept.
    #[error("cancelled")]
    Cancelled,
    /// The container was closed: a [`Shared`](crate::Shared), a
    /// [`ReadPool`](crate::ReadPool) or a [`Reader`](crate::Reader) was used
    /// after [`Shared::close`](crate::Shared::close) or
    /// [`Container::close`](crate::Container::close).
    #[error("the container is closed")]
    Closed,
    /// A setting's stored value is not a valid value of the type its
    /// [`Setting`](crate::Setting) names, e.g. text read as a number.
    #[error("setting {key:?} does not hold a valid {expected}: {source}")]
    InvalidSetting {
        /// The setting's key.
        key: String,
        /// The Rust type it was read as.
        expected: &'static str,
        /// Why the stored bytes are not one.
        #[source]
        source: BoxError,
    },

    // ---- arguments and internals ----------------------------------------
    /// A bad argument, or a setting that cannot apply to the call
    /// (described here).
    #[error("invalid argument: {0}")]
    Invalid(&'static str),
    /// Raw SQL tried something only the container itself may do, such as
    /// touching an `nvlhd_*` table.
    #[error("not allowed through raw SQL: {0}")]
    Denied(String),
    /// Compressing or decompressing a stream failed.
    #[error("compression failed: {0}")]
    Compression(#[source] std::io::Error),
    /// Deriving a password's key failed: parameters the
    /// [`PasswordKdf`](crate::PasswordKdf) refuses.
    #[error("key derivation ({name}) failed: {source}")]
    Kdf {
        /// The algorithm that failed.
        name: KdfName,
        /// Its error.
        #[source]
        source: BoxError,
    },
    /// A cryptographic primitive failed (a wrong key is [`Error::WrongKey`];
    /// a page that fails to authenticate is [`Error::Corrupt`]).
    #[error("crypto operation failed")]
    Crypto,
    /// An earlier panic left shared state unusable.
    #[error("an earlier panic left the container's state poisoned")]
    Poisoned,
    /// An error from your own code, passed through: a migration or another
    /// callback. Get it back with [`Error::downcast_ref`].
    #[error(transparent)]
    External(BoxError),
    /// A stream write's bytes were not what
    /// [`StreamWrite::expect`](crate::StreamWrite::expect) said: the named
    /// property (`"content hash"`, `"plain size"`) differs. The previous
    /// stream is left as it was.
    #[error("the written stream's {0} is not the one expected")]
    ContentMismatch(&'static str),
}

/// What [`Error::NotFound`] did not find, or [`Error::AlreadyExists`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Entity {
    /// An object.
    Object,
    /// A tag.
    Tag,
    /// A collection.
    Collection,
    /// A key slot.
    KeySlot,
    /// An object's named stream.
    Stream,
}

impl fmt::Display for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Object => "object",
            Self::Tag => "tag",
            Self::Collection => "collection",
            Self::KeySlot => "key slot",
            Self::Stream => "stream",
        })
    }
}

/// The category of an [`Error`], in the style of [`std::io::ErrorKind`]:
/// what an application does about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Ask for credentials (again): [`Error::WrongKey`],
    /// [`Error::CredentialsRequired`], [`Error::NoMatchingSlot`],
    /// [`Error::NotProtected`], [`Error::InvalidRecoveryKey`],
    /// [`Error::Unlocker`].
    Credentials,
    /// Not a container at all.
    NotContainer,
    /// A container this build or application cannot use: another app's,
    /// a newer format or schema, a too-expensive key slot or one whose
    /// password KDF is not registered, mismatched migrations, or data in a
    /// custom codec it was not given ([`Error::CodecUnavailable`]).
    Incompatible,
    /// A conversion has not finished ([`Error::Incomplete`]).
    Incomplete,
    /// Damaged: [`Error::Corrupt`].
    Corrupt,
    /// In use elsewhere: [`Error::Locked`], [`Error::ReadersOpen`].
    Busy,
    /// The container, or its file or folder, cannot be written.
    ReadOnly,
    /// Something a write named does not exist ([`Error::NotFound`]).
    NotFound(Entity),
    /// An id given to create something is taken ([`Error::AlreadyExists`]).
    AlreadyExists(Entity),
    /// A progress callback stopped a long operation ([`Error::Cancelled`]).
    Cancelled,
    /// The container was closed ([`Error::Closed`]).
    Closed,
    /// A bad argument, a refused raw SQL statement or a setting read as the
    /// wrong type (a bug in the caller), or a stream write that did not
    /// match its expectations ([`Error::ContentMismatch`]).
    InvalidInput,
    /// Another file system or index error.
    Io,
    /// [`Error::External`] or [`Error::Unlocker`]'s source: your own error.
    External,
    /// A bug or broken invariant inside nvlhd.
    Internal,
}

impl From<crate::crypto::page_crypto::PageFailed> for Error {
    fn from(failed: crate::crypto::page_crypto::PageFailed) -> Self {
        Self::corrupt(format!("page {} failed to authenticate", failed.0))
    }
}

impl<T> From<std::sync::PoisonError<T>> for Error {
    fn from(_: std::sync::PoisonError<T>) -> Self {
        Self::Poisoned
    }
}

impl Error {
    pub(crate) fn corrupt(message: impl Into<String>) -> Self {
        Self::Corrupt(message.into())
    }

    /// Wraps an error from your own code, e.g. to return it from a
    /// migration.
    pub fn external(error: impl Into<BoxError>) -> Self {
        Self::External(error.into())
    }

    /// Which category this error is in; see [`ErrorKind`].
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        if self.is_read_only() {
            return ErrorKind::ReadOnly;
        }
        match self {
            Self::WrongKey
            | Self::CredentialsRequired
            | Self::NoMatchingSlot
            | Self::NotProtected
            | Self::InvalidRecoveryKey
            | Self::Unlocker { .. } => ErrorKind::Credentials,
            Self::NotContainer => ErrorKind::NotContainer,
            Self::AppIdMismatch { .. }
            | Self::Unsupported(_)
            | Self::SchemaTooNew { .. }
            | Self::SchemaTooOld { .. }
            | Self::MigrationMismatch { .. }
            | Self::KdfTooExpensive { .. }
            | Self::KdfUnavailable { .. }
            | Self::CodecUnavailable(_) => ErrorKind::Incompatible,
            Self::Incomplete => ErrorKind::Incomplete,
            Self::Corrupt(_) => ErrorKind::Corrupt,
            Self::Db(error)
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseCorrupt) =>
            {
                ErrorKind::Corrupt
            }
            Self::Locked | Self::ReadersOpen => ErrorKind::Busy,
            Self::NotFound(entity) => ErrorKind::NotFound(*entity),
            Self::AlreadyExists(entity) => ErrorKind::AlreadyExists(*entity),
            Self::Cancelled => ErrorKind::Cancelled,
            Self::Closed => ErrorKind::Closed,
            Self::InvalidSetting { .. } => ErrorKind::InvalidInput,
            Self::Invalid(_) | Self::Denied(_) => ErrorKind::InvalidInput,
            Self::Io(_) | Self::Db(_) => ErrorKind::Io,
            Self::External(_) => ErrorKind::External,
            Self::ReadOnly => ErrorKind::ReadOnly,
            Self::Compression(_) | Self::Kdf { .. } | Self::Crypto | Self::Poisoned => {
                ErrorKind::Internal
            }
            Self::ContentMismatch(_) => ErrorKind::InvalidInput,
        }
    }

    /// Whether the container, or the folder it is in, cannot be written:
    /// [`Error::ReadOnly`], a permission or read-only file system error, or
    /// SQLite's "attempt to write a readonly database".
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        match self {
            Self::ReadOnly => true,
            Self::Io(error) => matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ),
            Self::Db(error) => error.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly),
            _ => false,
        }
    }

    /// Whether this is a credentials problem: ask for the password again.
    #[must_use]
    pub fn is_credentials(&self) -> bool {
        self.kind() == ErrorKind::Credentials
    }

    /// Your own error, if this passes one through ([`Error::External`],
    /// [`Error::Unlocker`] or [`Error::Kdf`]) and it is an `E`.
    #[must_use]
    pub fn downcast_ref<E: std::error::Error + 'static>(&self) -> Option<&E> {
        match self {
            Self::External(source) | Self::Unlocker { source, .. } | Self::Kdf { source, .. } => {
                source.downcast_ref()
            }
            _ => None,
        }
    }
}

/// An I/O error about `path`: its message names the file, and its
/// [`std::io::ErrorKind`] is kept.
pub(crate) fn io_error_at(path: &Path, error: std::io::Error) -> std::io::Error {
    std::io::Error::new(
        error.kind(),
        PathError {
            path: path.to_path_buf(),
            source: error,
        },
    )
}

/// An I/O error and the file it was about, in the style of `fs-err`.
#[derive(Debug)]
struct PathError {
    path: PathBuf,
    source: std::io::Error,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.source)
    }
}

impl std::error::Error for PathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}
