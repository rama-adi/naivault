use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("vault container error: {0}")]
    Container(nvlhd::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("crypto operation failed")]
    Crypto,
    /// The password does not unlock the vault.
    #[error("that password does not unlock this vault")]
    WrongPassword,
    #[error("master password is required for this lock mode")]
    MissingPassword,
    #[error("master password must not be provided for open mode")]
    UnexpectedPassword,
    #[error("vault is configured as open and should be unlocked without a password")]
    PasswordNotExpected,
    #[error("invalid metadata: {0}")]
    InvalidMetadata(&'static str),
    /// An image to import is not a PNG NaiVault can read.
    #[error("invalid image: {0}")]
    InvalidImage(String),
    #[error("internal error: {0}")]
    Internal(&'static str),
    #[error("remote write access denied by the vault access policy")]
    WriteDenied,
    /// The vault file or its folder cannot be written.
    #[error("the vault is read-only")]
    ReadOnly,
    /// Another session (in this or another process) has the vault open.
    #[error("the vault is already open elsewhere")]
    Locked,
    #[error("not found: {0}")]
    NotFound(&'static str),
    #[error("server error: {0}")]
    Server(String),
}

impl From<nvlhd::Error> for StoreError {
    fn from(error: nvlhd::Error) -> Self {
        match error {
            nvlhd::Error::Db(error) => Self::Db(error),
            nvlhd::Error::Crypto => Self::Crypto,
            nvlhd::Error::WrongKey | nvlhd::Error::NoMatchingSlot => Self::WrongPassword,
            nvlhd::Error::CredentialsRequired => Self::MissingPassword,
            nvlhd::Error::NotProtected => Self::PasswordNotExpected,
            nvlhd::Error::ReadOnly => Self::ReadOnly,
            nvlhd::Error::Locked => Self::Locked,
            nvlhd::Error::NotFound(entity) => Self::NotFound(match entity {
                nvlhd::Entity::Object => "image",
                nvlhd::Entity::Tag => "tag",
                nvlhd::Entity::Collection => "category",
                _ => "key slot",
            }),
            nvlhd::Error::Io(error) if is_read_only_io_error(&error) => Self::ReadOnly,
            nvlhd::Error::Io(error) => Self::Io(error),
            other => Self::Container(other),
        }
    }
}

impl StoreError {
    pub fn server(error: std::io::Error) -> Self {
        Self::Server(error.to_string())
    }

    /// Whether the vault (or its folder) cannot be written.
    pub fn is_read_only(&self) -> bool {
        match self {
            Self::ReadOnly => true,
            Self::Db(error) => is_read_only_db_error(error),
            Self::Io(error) => is_read_only_io_error(error),
            _ => false,
        }
    }
}

/// Whether `error` is SQLite's "attempt to write a readonly database": the
/// vault file, or the folder its journal lives in, is read-only. Opening a
/// schema 2 vault writes the schema 3 tables, so a plain open of such a file
/// fails this way too.
pub fn is_read_only_db_error(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly)
}

pub fn is_read_only_io_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
    )
}
