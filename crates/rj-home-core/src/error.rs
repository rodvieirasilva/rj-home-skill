use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Domain-level error enum mapped to stable RFC 9457 Problem Details codes.
#[derive(Debug, Error)]
pub enum AppError {
    #[error("configuration error: {0}")]
    Config(String),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("upstream service error: {0}")]
    Upstream(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("internal error: {0}")]
    Internal(String),
}

impl AppError {
    pub fn config(msg: impl Into<String>) -> Self {
        Self::Config(msg.into())
    }

    pub fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::Unauthorized(msg.into())
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::Forbidden(msg.into())
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    pub fn upstream(msg: impl Into<String>) -> Self {
        Self::Upstream(msg.into())
    }

    pub fn storage(msg: impl Into<String>) -> Self {
        Self::Storage(msg.into())
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }

    pub fn status_code(&self) -> u16 {
        match self {
            Self::Validation(_) => 400,
            Self::Unauthorized(_) => 401,
            Self::Forbidden(_) => 403,
            Self::NotFound(_) => 404,
            Self::Upstream(_) => 502,
            Self::Config(_) | Self::Storage(_) | Self::Internal(_) => 500,
        }
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Config(_) => "CONFIG_ERROR",
            Self::Validation(_) => "VALIDATION_ERROR",
            Self::Unauthorized(_) => "UNAUTHORIZED",
            Self::Forbidden(_) => "FORBIDDEN",
            Self::NotFound(_) => "NOT_FOUND",
            Self::Upstream(_) => "UPSTREAM_ERROR",
            Self::Storage(_) => "STORAGE_ERROR",
            Self::Internal(_) => "INTERNAL_ERROR",
        }
    }

    pub fn to_problem_details(&self, request_id: Option<&str>) -> ProblemDetails {
        let status = self.status_code();
        let detail = match self {
            Self::Storage(_) | Self::Internal(_) => {
                "An internal error occurred. Check server logs with the request_id.".to_string()
            }
            _ => self.to_string(),
        };

        ProblemDetails {
            problem_type: format!(
                "https://rj-home.local/errors/{}",
                self.error_code().to_lowercase()
            ),
            title: self.error_code().to_string(),
            status,
            detail,
            code: self.error_code().to_string(),
            request_id: request_id.map(ToOwned::to_owned),
        }
    }
}

/// RFC 9457 Problem Details response body.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProblemDetails {
    #[serde(rename = "type")]
    pub problem_type: String,
    pub title: String,
    pub status: u16,
    pub detail: String,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_errors_to_problem_details_without_leaking_internals() {
        let storage_err = AppError::storage("sqlite constraint failed at /secret/path");
        let pd = storage_err.to_problem_details(Some("req-1"));
        assert_eq!(pd.status, 500);
        assert_eq!(pd.code, "STORAGE_ERROR");
        assert!(!pd.detail.contains("/secret/path"));
        assert_eq!(pd.request_id.as_deref(), Some("req-1"));

        let unauth = AppError::unauthorized("invalid signature");
        let pd2 = unauth.to_problem_details(None);
        assert_eq!(pd2.status, 401);
        assert!(pd2.detail.contains("invalid signature"));
    }
}
