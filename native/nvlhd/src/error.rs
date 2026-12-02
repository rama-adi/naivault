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
    /// `raw_sql()` tried to change something only the crate may change.
    #[error("not allowed through raw_sql: {0}")]
    Denied(String),
}

impl Error {
    pub(crate) fn corrupt(message: impl Into<String>) -> Self {
        Self::Corrupt(message.into())
    }
}
