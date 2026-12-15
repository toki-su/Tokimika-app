//! JSON auth API: /api/auth/{register,login,logout}.

use axum::{http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use validator::Validate;

use crate::{
    error::{AppError, AppResult},
    services::auth::{AuthSession, Credentials},
};

pub async fn register(mut auth: AuthSession, Json(mut creds): Json<Credentials>) -> AppResult<(StatusCode, Json<Value>)> {
    creds.email = creds.email.trim().to_string();
    creds.validate()?;
    let user = auth
        .backend
        .register(&creds)
        .await
        .map_err(|e| AppError::Internal(e.into()))?
        .ok_or_else(|| AppError::Conflict("Этот email уже зарегистрирован".into()))?;
    auth.login(&user).await.map_err(|e| AppError::Internal(anyhow::anyhow!("login: {e}")))?;
    Ok((StatusCode::CREATED, Json(json!({ "user": user }))))
}

#[derive(Debug, Deserialize, Validate)]
pub struct LoginIn {
    #[validate(email, length(max = 254))]
    pub email: String,
    #[validate(length(min = 1, max = 128))]
    pub password: String,
}

pub async fn login(mut auth: AuthSession, Json(mut input): Json<LoginIn>) -> AppResult<Json<Value>> {
    input.email = input.email.trim().to_string();
    input.validate()?;
    let creds = Credentials { email: input.email, password: input.password };
    let user = auth
        .authenticate(creds)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("authenticate: {e}")))?
        .ok_or(AppError::InvalidCredentials)?;
    auth.login(&user).await.map_err(|e| AppError::Internal(anyhow::anyhow!("login: {e}")))?;
    Ok(Json(json!({ "user": user })))
}

pub async fn logout(mut auth: AuthSession) -> AppResult<StatusCode> {
    auth.logout().await.map_err(|e| AppError::Internal(anyhow::anyhow!("logout: {e}")))?;
    Ok(StatusCode::NO_CONTENT)
}
