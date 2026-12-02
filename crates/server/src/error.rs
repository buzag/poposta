use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use poposta_api_types::ApiError;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("not signed in")]
    Unauthorized,
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Conflict(String),
    /// 409 with a structured JSON body (e.g. a colleague replied meanwhile).
    #[error("conflict")]
    ConflictJson(serde_json::Value),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Stalwart(#[from] poposta_stalwart::Error),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type ApiResult<T> = Result<T, AppError>;

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            AppError::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            AppError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            AppError::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            AppError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            AppError::ConflictJson(v) => return (StatusCode::CONFLICT, Json(v.clone())).into_response(),
            AppError::Db(_) | AppError::Stalwart(_) | AppError::Other(_) => {
                tracing::error!(error = %self, "request failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        };
        let message = match status {
            StatusCode::INTERNAL_SERVER_ERROR => "Something went wrong. Please try again.".to_string(),
            _ => self.to_string(),
        };
        (status, Json(ApiError { error: code.into(), message })).into_response()
    }
}
