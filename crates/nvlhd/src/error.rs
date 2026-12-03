use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("index error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// A page, key slot or superblock failed to authenticate. For a
    /// password slot this is also what a wrong password looks like.
    #[error("crypto operation failed")]
    Crypto,
    #[error("not an NVLHD container")]
    NotContainer,
    #[error("container belongs to another application")]
    AppIdMismatch,
    #[error("unsupported NVLHD container: {0}")]
    Unsupported(&'static str),
    #[error("corrupt container: {0}")]
    Corrupt(String),
    #[error("a password is required to unlock this container")]
    MissingPassword,
    #[error("this container is not password protected")]
    PasswordNotExpected,
    #[error("the container is already open")]
    Locked,
    #[error("the container is open read-only")]
    ReadOnly,
    /// The container's conversion has not finished (`INCOMPLETE` is set).
    #[error("the container is incomplete")]
    Incomplete,
    #[error("not found: {0}")]
    NotFound(&'static str),
    #[error("invalid argument: {0}")]
    Invalid(&'static str),
    /// Raw SQL (`raw_query`, `raw_execute`) tried something the authorizer
    /// forbids, such as changing an `nvlhd_*` table.
    #[error("not allowed through raw SQL: {0}")]
    Denied(String),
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
}
