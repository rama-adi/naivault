use super::*;

pub(crate) fn parse_lock_mode(value: &str) -> Result<core::LockMode> {
    match value {
        "open" => Ok(core::LockMode::Open),
        "password" => Ok(core::LockMode::MasterPassword),
        _ => Err(code_error("invalid_vault", "unsupported lock mode")),
    }
}

/// User-facing detail for a vault the app cannot write to.
const READ_ONLY_DETAIL: &str =
    "this vault file or its folder is read-only, so NaiVault cannot write to it";

pub(crate) fn map_db_open_error(error: rusqlite::Error) -> Error {
    if core::error::is_read_only_db_error(&error) {
        return code_error("read_only_vault", format!("{READ_ONLY_DETAIL}: {error}"));
    }
    code_error(
        "invalid_vault",
        format!("this file cannot be opened as a vault: {error}"),
    )
}

/// Creating a vault file: SQLite cannot open (create) the file, or write to
/// it, when its folder or the file is read-only.
pub(crate) fn map_db_create_error(error: rusqlite::Error) -> Error {
    if core::error::is_read_only_db_error(&error)
        || error.sqlite_error_code() == Some(rusqlite::ErrorCode::CannotOpen)
    {
        return code_error(
            "read_only_vault",
            format!("cannot create a vault file in this folder: {error}"),
        );
    }
    map_db_open_error(error)
}

pub(crate) fn map_replace_error(error: std::io::Error) -> Error {
    let code = match error.kind() {
        std::io::ErrorKind::InvalidData => "invalid_vault",
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            "read_only_vault"
        }
        _ => "native_failure",
    };
    code_error(
        code,
        format!("the existing file at this path could not be replaced: {error}"),
    )
}

pub(crate) fn map_store_error(error: core::StoreError) -> Error {
    match error {
        core::StoreError::MissingPassword => {
            code_error("missing_password", "this vault needs its master password")
        }
        core::StoreError::UnexpectedPassword | core::StoreError::PasswordNotExpected => {
            code_error(
                "unexpected_password",
                "this vault opens without a password; leave the password field empty",
            )
        }
        core::StoreError::Crypto => code_error(
            "wrong_password",
            "that password did not unlock this vault. Check it and try again",
        ),
        core::StoreError::InvalidMetadata(message) => code_error("invalid_vault", message),
        core::StoreError::Internal(message) => code_error("native_failure", message),
        core::StoreError::WriteDenied => code_error(
            "access_denied",
            "the host is blocking remote changes. On the host, set LAN default access to read/write, then retry",
        ),
        core::StoreError::Server(message) => code_error("native_failure", message),
        core::StoreError::Db(error) if core::error::is_read_only_db_error(&error) => {
            code_error("read_only_vault", format!("{READ_ONLY_DETAIL}: {error}"))
        }
        core::StoreError::Db(error) => code_error("native_failure", error.to_string()),
        core::StoreError::Serde(error) => code_error("native_failure", error.to_string()),
    }
}

pub(crate) fn code_error(code: &str, message: impl Into<String>) -> Error {
    Error::new(
        Status::GenericFailure,
        format!("{code}: {}", message.into()),
    )
}
