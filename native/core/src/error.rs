//! Shared error classification and client-visible error codes.

pub use nadeko_core::error::{AppError, ErrorKind};

pub const CODE_DUPLICATE_SOURCE: &str = "duplicate_source";
pub const CODE_READ_ONLY: &str = "read_only";
pub const CODE_REMOTE_DELETE_UNKNOWN: &str = "remote_delete_unknown";
pub const CODE_SOURCE_MISMATCH: &str = "source_mismatch";
pub const CODE_SOURCE_NOT_FOUND: &str = "source_not_found";
pub const CODE_SOURCE_REPLACED: &str = "source_replaced";
pub const CODE_TRACK_NOT_FOUND: &str = "track_not_found";
pub const CODE_PARTIAL_DELETION: &str = "partial_deletion";

pub fn is_read_only(error: &AppError) -> bool {
    error.kind() == ErrorKind::Forbidden && error.code() == CODE_READ_ONLY
}

pub fn internal<E>(error: E) -> AppError
where
    E: std::error::Error + Send + Sync + 'static,
{
    AppError::from(anyhow::Error::new(error))
}
