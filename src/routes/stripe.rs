//! /api/stripe/{checkout,portal,webhook}

use axum::{
    body::Bytes,
    extract::{FromRequest, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Form, Json,
};
use serde::Deserialize;
use serde_json::json;
use tower_sessions::Session;
use validator::Validate;

use crate::{
    error::{AppError, AppResult},
    middleware::csrf,
    models::plan,
    services::{auth::AuthSession, stripe as svc},
    state::AppState,
};

#[derive(Debug, Deserialize, Validate)]
pub struct CheckoutIn {
    #[validate(length(min = 1, max = 255))]
    pub price_id: String,
    /// "subscription" | "payment"
    #[validate(length(min = 1, max = 20))]
    pub mode: String,
    #[serde(default)]
    pub csrf: String,
}

fn is_form(req: &Request) -> bool {
    req.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("application/x-www-form-urlencoded"))
}

/// Accepts JSON (`200 { "url": … }`) or the pricing-page form (303 redirect to Stripe).
pub async fn checkout(State(state): State<AppState>, auth: AuthSession, session: Session, req: Request) -> AppResult<Response> {
    let form = is_form(&req);
    let input: CheckoutIn = if form {
        Form::<CheckoutIn>::from_request(req, &state).await.map_err(|e| AppError::BadRequest(e.body_text()))?.0
    } else {
        Json::<CheckoutIn>::from_request(req, &state).await.map_err(|e| AppError::BadRequest(e.body_text()))?.0
    };
    input.validate()?;
    if form {
        csrf::verify(&session, &input.csrf).await?;
    }
    let Some(user) = auth.user else {
        return if form { Ok(Redirect::to("/login?next=/pricing").into_response()) } else { Err(AppError::Unauthorized) };
    };
    // Only prices of our own plans can be bought, and only in the matching mode.
    let plan = plan::by_stripe_price(&state.pool, &input.price_id)
        .await?
        .ok_or_else(|| AppError::BadRequest("Неизвестный тариф".into()))?;
    if plan.checkout_mode() != Some(input.mode.as_str()) {
        return Err(AppError::BadRequest("Режим оплаты не совпадает с тарифом".into()));
    }
    let url = svc::create_checkout(&state, &user, &plan).await?;
    Ok(if form { Redirect::to(&url).into_response() } else { Json(json!({ "url": url })).into_response() })
}

#[derive(Debug, Deserialize)]
pub struct PortalIn {
    #[serde(default)]
    pub csrf: String,
}

/// POST /api/stripe/portal (form from /account) → 303 to the Stripe Billing Portal.
pub async fn portal(State(state): State<AppState>, auth: AuthSession, session: Session, Form(input): Form<PortalIn>) -> AppResult<Redirect> {
    csrf::verify(&session, &input.csrf).await?;
    let user = auth.user.ok_or(AppError::Unauthorized)?;
    Ok(Redirect::to(&svc::create_portal(&state, &user).await?))
}

/// POST /api/stripe/webhook — raw body, verified signature.
pub async fn webhook(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> AppResult<StatusCode> {
    let secret = state.config.stripe_webhook_secret.as_deref().filter(|s| !s.is_empty()).ok_or(AppError::StripeDisabled)?;
    let signature = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| AppError::BadRequest("Нет заголовка Stripe-Signature".into()))?;
    let payload = std::str::from_utf8(&body).map_err(|_| AppError::BadRequest("Тело не в UTF-8".into()))?;
    svc::verify_webhook(payload, signature, secret)?;
    let event: serde_json::Value = serde_json::from_str(payload).map_err(|_| AppError::BadRequest("Некорректный JSON".into()))?;
    let id = event.get("id").and_then(|v| v.as_str()).unwrap_or("?").to_string();
    let outcome = svc::handle_event(&state, &event).await?;
    tracing::info!(event = %id, kind = event.get("type").and_then(|v| v.as_str()).unwrap_or("?"), %outcome, "stripe webhook");
    Ok(StatusCode::OK)
}
