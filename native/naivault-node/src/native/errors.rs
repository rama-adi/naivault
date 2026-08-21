use super::*;

pub(crate) fn parse_lock_mode(value: &str) -> Result<LockMode> {
    match value {
        "open" => Ok(LockMode::Open),
        "password" => Ok(LockMode::MasterPassword),
        _ => Err(code_error("invalid_vault", "unsupported lock mode")),
    }
}

pub(crate) fn map_db_open_error(error: rusqlite::Error) -> Error {
    code_error(
        "invalid_vault",
        format!("this file cannot be opened as a vault: {error}"),
    )
}

pub(crate) fn map_store_error(error: StoreError) -> Error {
    match error {
        StoreError::MissingPassword => {
            code_error("missing_password", "this vault needs its master password")
        }
        StoreError::UnexpectedPassword | StoreError::PasswordNotExpected => code_error(
            "unexpected_password",
            "this vault opens without a password; leave the password field empty",
        ),
        StoreError::Crypto => code_error(
            "wrong_password",
            "that password did not unlock this vault. Check it and try again",
        ),
        StoreError::InvalidMetadata(message) => code_error("invalid_vault", message),
        StoreError::Internal(message) => code_error("native_failure", message),
        StoreError::WriteDenied => code_error(
            "access_denied",
            "the host is blocking remote changes. On the host, set LAN default access to read/write, then retry",
        ),
        StoreError::Server(message) => code_error("native_failure", message),
        StoreError::Db(error) => code_error("native_failure", error.to_string()),
        StoreError::Serde(error) => code_error("native_failure", error.to_string()),
    }
}

pub(crate) fn code_error(code: &str, message: impl Into<String>) -> Error {
    Error::new(
        Status::GenericFailure,
        format!("{code}: {}", message.into()),
    )
}
