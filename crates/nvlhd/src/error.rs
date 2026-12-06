use std::fmt;

use thiserror::Error;

use crate::ids::AppId;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("index error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// The credentials unlocked no key slot: a wrong password, raw key or
    /// custom key.
    #[error("wrong password or key")]
    WrongKey,
    /// The container is protected and no credentials were given.
    #[error("this container needs a password or key to open")]
    CredentialsRequired,
    /// Credentials were given for a container that has no protection.
    #[error("this container is not protected; open it without a password or key")]
    NotProtected,
    /// A cryptographic primitive failed (a wrong key is [`Error::WrongKey`];
    /// a page that fails to authenticate is [`Error::Corrupt`]).
    #[error("crypto operation failed")]
    Crypto,
    #[error("not an NVLHD container")]
    NotContainer,
    #[error("container belongs to another application ({found}, expected {expected})")]
    AppIdMismatch { expected: AppId, found: AppId },
    #[error("unsupported NVLHD container: {0}")]
    Unsupported(&'static str),
    #[error("corrupt container: {0}")]
    Corrupt(String),
    /// Another handle, in this or another process, has the container open.
    #[error("the container is already open")]
    Locked,
    #[error("the container is open read-only")]
    ReadOnly,
    /// The container's conversion has not finished. Open it with
    /// [`Options::incomplete`](crate::Options::incomplete) to resume it.
    #[error("the container is incomplete")]
    Incomplete,
    /// [`Container::close`](crate::Container::close) ran while a
    /// [`Reader`](crate::Reader) was still open. The file is left as after
    /// a crash: the next open recovers it.
    #[error("the container was closed while readers were still open")]
    ReadersOpen,
    #[error("{0} not found")]
    NotFound(Entity),
    #[error("invalid argument: {0}")]
    Invalid(&'static str),
    /// Raw SQL tried something only the container itself may do, such as
    /// touching an `nvlhd_*` table.
    #[error("not allowed through raw SQL: {0}")]
    Denied(String),
    /// The container's application schema is newer than the migrations
    /// this build knows.
    #[error("application schema {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: u32, supported: u32 },
}

/// What [`Error::NotFound`] did not find.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Entity {
    Object,
    Tag,
    Collection,
    KeySlot,
}

impl fmt::Display for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Object => "object",
            Self::Tag => "tag",
            Self::Collection => "collection",
            Self::KeySlot => "key slot",
        })
    }
}

impl From<crate::page_crypto::PageFailed> for Error {
    fn from(failed: crate::page_crypto::PageFailed) -> Self {
        Self::corrupt(format!("page {} failed to authenticate", failed.0))
    }
}

impl Error {
    pub(crate) fn corrupt(message: impl Into<String>) -> Self {
        Self::Corrupt(message.into())
    }

    /// Whether the container, or the folder it is in, cannot be written:
    /// [`Error::ReadOnly`], a permission or read-only file system error, or
    /// SQLite's "attempt to write a readonly database".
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
}
