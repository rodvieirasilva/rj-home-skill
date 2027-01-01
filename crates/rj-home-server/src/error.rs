use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rj_home_core::observability::{capture_stacktrace, exception_message_of, exception_type_of};
use rj_home_core::AppError;

/// Error details carried from a failed handler to the request-logging middleware so
/// a failed request produces exactly one structured log record with `exception.*`.
#[derive(Debug, Clone)]
pub struct RequestErrorDetails {
    pub exception_type: String,
    pub exception_message: String,
    pub exception_stacktrace: String,
}

/// Thin HTTP wrapper rendering `AppError` as RFC 9457 `application/problem+json`.
pub struct ApiError {
    pub inner: AppError,
    pub request_id: Option<String>,
}

impl ApiError {
    pub fn new(inner: AppError, request_id: Option<String>) -> Self {
        Self { inner, request_id }
    }
}

impl From<AppError> for ApiError {
    fn from(inner: AppError) -> Self {
        Self {
            inner,
            request_id: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.inner.status_code())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let details = self.inner.to_problem_details(self.request_id.as_deref());
        let mut resp = (status, Json(details)).into_response();
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        resp.extensions_mut().insert(RequestErrorDetails {
            exception_type: exception_type_of(&self.inner).to_string(),
            exception_message: exception_message_of(&self.inner),
            exception_stacktrace: capture_stacktrace(),
        });
        resp
    }
}
