//! Application errors. API responses are JSON `{ "error": "...", "code": "..." }`.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Проверьте введённые данные")]
    Validation(#[from] validator::ValidationErrors),
    #[error("{0}")]
    BadRequest(String),
    #[error("Нужно войти в аккаунт")]
    Unauthorized,
    #[error("Неверный email или пароль")]
    InvalidCredentials,
    #[error("Недостаточно прав")]
    Forbidden,
    #[error("Не найдено")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error("Слишком много запросов, попробуйте позже")]
    TooManyRequests,
    #[error("Платёжный сервис недоступен: {0}")]
    Stripe(String),
    #[error("Оплата не настроена на сервере")]
    StripeDisabled,
    #[error("Ошибка базы данных")]
    Database(#[from] sqlx::Error),
    #[error("Внутренняя ошибка сервера")]
    Internal(#[from] anyhow::Error),
}

impl AppError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Validation(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized | Self::InvalidCredentials => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
            Self::Stripe(_) => StatusCode::BAD_GATEWAY,
            Self::StripeDisabled => StatusCode::SERVICE_UNAVAILABLE,
            Self::Database(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation_failed",
            Self::BadRequest(_) => "bad_request",
            Self::Unauthorized => "unauthorized",
            Self::InvalidCredentials => "invalid_credentials",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict(_) => "conflict",
            Self::TooManyRequests => "rate_limited",
            Self::Stripe(_) => "stripe_error",
            Self::StripeDisabled => "stripe_disabled",
            Self::Database(_) => "database_error",
            Self::Internal(_) => "internal_error",
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        if status.is_server_error() {
            // Details go to the log, never to the client.
            tracing::error!(error = ?self, "request failed");
        }
        let mut body = json!({ "error": self.to_string(), "code": self.code() });
        if let Self::Validation(errors) = &self {
            body["fields"] = json!(errors
                .field_errors()
                .iter()
                .map(|(field, errs)| (field.to_string(), errs.iter().map(|e| e.code.to_string()).collect::<Vec<_>>()))
                .collect::<std::collections::BTreeMap<_, _>>());
        }
        (status, Json(body)).into_response()
    }
}

impl From<stripe::StripeError> for AppError {
    fn from(err: stripe::StripeError) -> Self {
        tracing::warn!(error = %err, "stripe request failed");
        Self::Stripe(err.to_string())
    }
}

impl From<askama::Error> for AppError {
    fn from(err: askama::Error) -> Self {
        Self::Internal(anyhow::anyhow!("template: {err}"))
    }
}

pub type AppResult<T> = Result<T, AppError>;
