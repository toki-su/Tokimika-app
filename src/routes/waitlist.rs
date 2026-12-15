use axum::{extract::State, http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use validator::Validate;

use crate::{error::AppResult, models::user::normalize_email, state::AppState};

#[derive(Debug, Deserialize, Validate)]
pub struct WaitlistIn {
    #[validate(email, length(max = 254))]
    pub email: String,
    #[validate(length(max = 64))]
    pub source: Option<String>,
}

/// POST /api/waitlist — 201 `{ "ok": true }` also for an email that is already on the list
/// (the response never reveals who signed up).
pub async fn join(State(state): State<AppState>, Json(mut input): Json<WaitlistIn>) -> AppResult<(StatusCode, Json<Value>)> {
    // Copy-pasted addresses often carry spaces; trim before validating.
    input.email = input.email.trim().to_string();
    input.validate()?;
    let email = normalize_email(&input.email);
    let source = input.source.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let inserted = sqlx::query_scalar!(
        "INSERT INTO waitlist (email, source) VALUES ($1, $2) ON CONFLICT (email) DO NOTHING RETURNING id",
        email,
        source
    )
    .fetch_optional(&state.pool)
    .await?;
    if inserted.is_some() {
        state.mailer.waitlist_welcome(&email);
    }
    Ok((StatusCode::CREATED, Json(json!({ "ok": true }))))
}
