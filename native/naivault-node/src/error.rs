use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("crypto operation failed")]
    Crypto,
    #[error("master password is required for this lock mode")]
    MissingPassword,
    #[error("master password must not be provided for open mode")]
    UnexpectedPassword,
    #[error("vault is configured as open and should be unlocked without a password")]
    PasswordNotExpected,
    #[error("invalid metadata: {0}")]
    InvalidMetadata(&'static str),
    #[error("internal error: {0}")]
    Internal(&'static str),
    #[error("remote write access denied by the vault access policy")]
    WriteDenied,
    #[error("server error: {0}")]
    Server(String),
}

impl StoreError {
    pub(crate) fn server(error: std::io::Error) -> Self {
        Self::Server(error.to_string())
    }
}
