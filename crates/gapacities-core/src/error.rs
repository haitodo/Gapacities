use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("Vault is locked. Please unlock with your passphrase.")]
    VaultLocked,

    #[error("Invalid credentials or passphrase.")]
    AuthenticationFailed,

    #[error("Rate limited: please wait {0} seconds before retrying.")]
    RateLimited(u64),

    #[error("Invalid input: {0}")]
    Validation(String),

    #[error("Resource not found: {0}")]
    NotFound(String),

    #[error(
        "添付ファイル（{0}.gblob）が端末にも同期先にもないため、送信を中止しました。変更は送信待ちです。ファイルを復元してから再度同期してください。"
    )]
    MissingSyncAttachment(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    #[error("Database error: {0}")]
    Database(String),

    #[error("Cryptography error: {0}")]
    Crypto(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("Network error: {0}")]
    Network(String),

    #[error("Integrity verification failed: {0}")]
    Integrity(String),
}

#[derive(Debug, Serialize)]
pub struct SerializableError {
    pub code: &'static str,
    pub message: String,
    #[serde(rename = "missingAttachment", skip_serializing_if = "Option::is_none")]
    pub missing_attachment: Option<String>,
}

impl AppError {
    pub fn missing_attachment(&self) -> Option<String> {
        match self {
            Self::MissingSyncAttachment(id) => Some(format!("{id}.gblob")),
            _ => None,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            AppError::VaultLocked => "VAULT_LOCKED",
            AppError::AuthenticationFailed => "AUTH_FAILED",
            AppError::RateLimited(_) => "RATE_LIMITED",
            AppError::Validation(_) => "VALIDATION_ERROR",
            AppError::NotFound(_) => "NOT_FOUND",
            AppError::MissingSyncAttachment(_) => "MISSING_SYNC_ATTACHMENT",
            AppError::Conflict(_) => "CONFLICT",
            AppError::Database(_) => "DATABASE_ERROR",
            AppError::Crypto(_) => "CRYPTO_ERROR",
            AppError::Io(_) => "IO_ERROR",
            AppError::Network(_) => "NETWORK_ERROR",
            AppError::Integrity(_) => "INTEGRITY_ERROR",
        }
    }
}

impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let payload = SerializableError {
            code: self.code(),
            message: self.to_string(),
            missing_attachment: self.missing_attachment(),
        };
        payload.serialize(serializer)
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(err: rusqlite::Error) -> Self {
        match err {
            rusqlite::Error::QueryReturnedNoRows => AppError::NotFound("record".into()),
            rusqlite::Error::SqliteFailure(sqlite_err, msg) => {
                use rusqlite::ErrorCode;
                let detail = msg.unwrap_or_else(|| sqlite_err.to_string());
                match sqlite_err.code {
                    ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
                        AppError::Integrity(detail)
                    }
                    ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                        AppError::Conflict(format!("Database busy: {detail}"))
                    }
                    ErrorCode::DiskFull => {
                        AppError::Io(format!("Disk full while writing database: {detail}"))
                    }
                    ErrorCode::ConstraintViolation => AppError::Validation(detail),
                    _ => AppError::Database(format!("{:?}: {detail}", sqlite_err.code)),
                }
            }
            other => AppError::Database(other.to_string()),
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        if let Some(code) = err.raw_os_error() {
            AppError::Io(format!("{} (os error {code}): {err}", err.kind()))
        } else {
            AppError::Io(format!("{}: {err}", err.kind()))
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        AppError::Validation(format!("Invalid JSON payload: {err}"))
    }
}

pub type AppResult<T> = Result<T, AppError>;
