use axum::{extract::State, Json};
use serde_json::{json, Value};

use crate::{
    error::{AppError, AppResult},
    models::{payment, subscription},
    services::auth::AuthSession,
    state::AppState,
};

/// GET /api/account — current user, plan/subscription and payment history size.
pub async fn me(State(state): State<AppState>, auth: AuthSession) -> AppResult<Json<Value>> {
    let user = auth.user.ok_or(AppError::Unauthorized)?;
    let sub = subscription::current_for_user(&state.pool, user.id).await?;
    let (payments, total) = payment::list(&state.pool, None, Some(user.id), 20, 0).await?;
    Ok(Json(json!({
        "user": user,
        "subscription": sub,
        "plan": sub.as_ref().filter(|s| matches!(s.status.as_str(), "active" | "trialing" | "past_due")).map(|s| &s.plan_id).cloned().unwrap_or_else(|| "free".into()),
        "payments": payments,
        "payments_total": total,
    })))
}
