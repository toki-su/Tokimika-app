//! Route guards. API paths answer JSON 401/403; pages redirect to /login.

use axum::{
    extract::Request,
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};

use crate::{error::AppError, services::auth::AuthSession};

fn is_api(req: &Request) -> bool {
    req.uri().path().starts_with("/api/")
}

fn login_redirect(req: &Request) -> Response {
    let next = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/account");
    let encoded: String = form_urlencoded_byte_serialize(next);
    Redirect::to(&format!("/login?next={encoded}")).into_response()
}

/// Minimal percent-encoding for the `next` parameter.
fn form_urlencoded_byte_serialize(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub async fn require_user(auth: AuthSession, req: Request, next: Next) -> Response {
    if auth.user.is_none() {
        return if is_api(&req) { AppError::Unauthorized.into_response() } else { login_redirect(&req) };
    }
    next.run(req).await
}

/// ADMIN or OWNER.
pub async fn require_admin(auth: AuthSession, req: Request, next: Next) -> Response {
    match &auth.user {
        None if is_api(&req) => AppError::Unauthorized.into_response(),
        None => login_redirect(&req),
        Some(user) if !user.role.is_admin() => {
            if is_api(&req) {
                AppError::Forbidden.into_response()
            } else {
                (axum::http::StatusCode::FORBIDDEN, axum::response::Html(
                    "<!doctype html><meta charset=utf-8><title>403</title><p style=\"font:16px system-ui;padding:2rem\">Недостаточно прав. <a href=\"/account\">В аккаунт</a></p>",
                )).into_response()
            }
        }
        Some(_) => next.run(req).await,
    }
}

/// Only accepts local paths for `?next=` (prevents open redirects such as `//evil.example`).
pub fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(p) if p.starts_with('/') && !p.starts_with("//") && !p.starts_with("/\\") && !p.contains("://") => p.to_string(),
        _ => "/account".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::safe_next;

    #[test]
    fn next_redirect_is_local_only() {
        assert_eq!(safe_next(Some("/admin/users?page=2")), "/admin/users?page=2");
        assert_eq!(safe_next(Some("//evil.example")), "/account");
        assert_eq!(safe_next(Some("https://evil.example")), "/account");
        assert_eq!(safe_next(Some("/\\evil.example")), "/account");
        assert_eq!(safe_next(None), "/account");
    }
}
