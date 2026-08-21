use super::*;

pub(crate) fn parse_lock_mode(value: &str) -> Result<LockMode> {
    match value {
        "open" => Ok(LockMode::Open),
        "password" => Ok(LockMode::MasterPassword),
        _ => Err(code_error("invalid_vault", "invalid lock mode")),
    }
}

pub(crate) fn map_db_open_error(error: rusqlite::Error) -> Error {
    code_error("invalid_vault", format!("open db failed: {error}"))
}

pub(crate) fn map_store_error(error: StoreError) -> Error {
    match error {
        StoreError::MissingPassword => {
            code_error("missing_password", "master password is required")
        }
        StoreError::UnexpectedPassword | StoreError::PasswordNotExpected => {
            code_error("unexpected_password", "password was not expected")
        }
        StoreError::Crypto => code_error("wrong_password", "password was incorrect"),
        StoreError::InvalidMetadata(message) => code_error("invalid_vault", message),
        StoreError::Internal(message) => code_error("native_failure", message),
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
