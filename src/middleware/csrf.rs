//! CSRF protection.
//!
//! * HTML forms carry a per-session synchronizer token (`csrf` field), checked by the handler.
//! * Every state-changing request must come from our own origin: a cross-site `Origin`
//!   (or `Sec-Fetch-Site: cross-site`) is rejected here. JSON endpoints additionally
//!   require `Content-Type: application/json`, which browsers cannot send cross-origin
//!   without a CORS preflight that this server does not allow.
//! * The Stripe webhook is exempt: it is authenticated by its signature.

use axum::{
    extract::{Request, State},
    http::{header, Method},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::Engine;
use rand::RngCore;
use subtle::ConstantTimeEq;
use tower_sessions::Session;

use crate::{error::AppError, state::AppState};

const KEY: &str = "csrf";

pub async fn token(session: &Session) -> Result<String, AppError> {
    if let Some(existing) = session.get::<String>(KEY).await.map_err(|e| AppError::Internal(e.into()))? {
        return Ok(existing);
    }
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let fresh = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    session.insert(KEY, &fresh).await.map_err(|e| AppError::Internal(e.into()))?;
    Ok(fresh)
}

pub async fn verify(session: &Session, submitted: &str) -> Result<(), AppError> {
    let expected = session.get::<String>(KEY).await.map_err(|e| AppError::Internal(e.into()))?;
    match expected {
        Some(expected) if !submitted.is_empty() && bool::from(expected.as_bytes().ct_eq(submitted.as_bytes())) => Ok(()),
        _ => Err(AppError::Forbidden),
    }
}

pub async fn same_origin_guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if safe || req.uri().path() == "/api/stripe/webhook" {
        return next.run(req).await;
    }
    let headers = req.headers();
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if origin != state.config.public_origin() {
            tracing::warn!(origin, path = %req.uri().path(), "cross-origin request blocked");
            return AppError::Forbidden.into_response();
        }
    }
    if headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) == Some("cross-site") {
        return AppError::Forbidden.into_response();
    }
    next.run(req).await
}
