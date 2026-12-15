//! Router assembly: routes, guards, sessions, rate limiting and HTTP middleware.

use std::{sync::Arc, time::Duration};

use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderName, StatusCode},
    middleware::{from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use axum_login::AuthManagerLayerBuilder;
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool};
use tower_governor::{
    governor::GovernorConfigBuilder,
    key_extractor::{KeyExtractor, PeerIpKeyExtractor, SmartIpKeyExtractor},
    GovernorError, GovernorLayer,
};
use tower_http::{
    compression::CompressionLayer,
    limit::RequestBodyLimitLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    services::{ServeDir, ServeFile},
    trace::{DefaultOnResponse, TraceLayer},
};
use tower_sessions::{
    cookie::{Key, SameSite},
    session_store::ExpiredDeletion,
    Expiry, SessionManagerLayer,
};
use tower_sessions_sqlx_store::PostgresStore;

use crate::{
    config::Config,
    error::AppError,
    middleware::{auth as guard, csrf, security},
    routes::{account, admin, auth, pages, stripe, waitlist},
    services::auth::Backend,
    state::AppState,
};

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

pub fn init_tracing(config: &Config) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "tomika_backend=info,tower_http=info".into());
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    // try_init: tests may initialise more than once.
    if config.log_format == "json" {
        let _ = builder.json().with_current_span(true).try_init();
    } else {
        let _ = builder.try_init();
    }
}

pub async fn connect(config: &Config) -> anyhow::Result<PgPool> {
    Ok(PgPoolOptions::new()
        .max_connections(20)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&config.database_url)
        .await?)
}

async fn health(State(state): State<AppState>) -> Response {
    match sqlx::query_scalar!(r#"SELECT 1 AS "one!""#).fetch_one(&state.pool).await {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        Err(error) => {
            tracing::error!(%error, "health check failed");
            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "ok": false }))).into_response()
        }
    }
}

fn rate_limit_error(err: GovernorError) -> axum::http::Response<Body> {
    match err {
        GovernorError::TooManyRequests { wait_time, .. } => {
            let mut res = AppError::TooManyRequests.into_response();
            if let Ok(value) = axum::http::HeaderValue::from_str(&wait_time.max(1).to_string()) {
                res.headers_mut().insert(axum::http::header::RETRY_AFTER, value);
            }
            res
        }
        other => {
            tracing::warn!(error = ?other, "rate limiter could not identify the client");
            AppError::BadRequest("Не удалось определить адрес клиента".into()).into_response()
        }
    }
}

/// Per client IP, shared by all credential/email endpoints: a burst of 10, then one request every 3 seconds.
fn limited<K>(router: Router<AppState>, key: K) -> Router<AppState>
where
    K: KeyExtractor + Send + Sync + 'static,
    K::Key: Send + Sync,
{
    let config = Arc::new(
        GovernorConfigBuilder::default()
            .per_second(3)
            .burst_size(10)
            .key_extractor(key)
            .error_handler(rate_limit_error)
            .finish()
            .expect("valid rate limit configuration"),
    );
    let limiter = config.limiter().clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(60));
        limiter.retain_recent();
    });
    router.layer(GovernorLayer { config })
}

/// Builds the full application. Also creates the session table (`tower_sessions` schema).
pub async fn build_app(state: AppState) -> anyhow::Result<Router> {
    let config = state.config.clone();

    let store = PostgresStore::new(state.pool.clone());
    store.migrate().await?;
    tokio::spawn(store.clone().continuously_delete_expired(tokio::time::Duration::from_secs(3600)));
    let sessions = SessionManagerLayer::new(store)
        .with_name("tomika_session")
        .with_secure(config.cookie_secure)
        .with_http_only(true)
        .with_same_site(SameSite::Lax)
        .with_expiry(Expiry::OnInactivity(time::Duration::days(14)))
        .with_private(Key::from(config.auth_secret.as_bytes()));
    let auth_layer = AuthManagerLayerBuilder::new(Backend::new(state.pool.clone()), sessions).build();

    // Endpoints that accept credentials or emails: rate limited per IP.
    let sensitive = Router::new()
        .route("/api/waitlist", post(waitlist::join))
        .route("/api/auth/register", post(auth::register))
        .route("/api/auth/login", post(auth::login))
        .route("/login", post(pages::login_submit))
        .route("/register", post(pages::register_submit));
    let sensitive = match (config.rate_limit, config.trust_proxy) {
        (false, _) => sensitive,
        (true, true) => limited(sensitive, SmartIpKeyExtractor),
        (true, false) => limited(sensitive, PeerIpKeyExtractor),
    };

    let api = Router::new()
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/stripe/checkout", post(stripe::checkout))
        .route("/api/stripe/webhook", post(stripe::webhook))
        .route("/api/content", get(admin::public_content))
        .route("/api/content/{slug}", get(admin::public_content_item))
        .merge(
            Router::new()
                .route("/api/account", get(account::me))
                .route("/api/stripe/portal", post(stripe::portal))
                .route_layer(from_fn(guard::require_user)),
        )
        .merge(
            Router::new()
                .route("/api/admin/stats", get(admin::api_stats))
                .route("/api/admin/users", get(admin::api_users))
                .route("/api/admin/users/{id}/role", post(admin::role_api))
                .route("/api/admin/users/{id}/block", post(admin::block_api))
                .route("/api/admin/subscriptions", get(admin::api_subscriptions))
                .route("/api/admin/subscriptions/sync", post(admin::sync_api))
                .route("/api/admin/payments", get(admin::api_payments))
                .route_layer(from_fn(guard::require_admin)),
        );

    let pages = Router::new()
        .route("/pricing", get(pages::pricing))
        .route("/login", get(pages::login_form))
        .route("/register", get(pages::register_form))
        .route("/logout", post(pages::logout_submit))
        .merge(Router::new().route("/account", get(pages::account)).route_layer(from_fn(guard::require_user)))
        .merge(
            Router::new()
                .route("/admin", get(admin::dashboard))
                .route("/admin/users", get(admin::users))
                .route("/admin/users/{id}/role", post(admin::role_form))
                .route("/admin/users/{id}/block", post(admin::block_form))
                .route("/admin/subscriptions", get(admin::subscriptions))
                .route("/admin/subscriptions/sync", post(admin::sync_form))
                .route("/admin/payments", get(admin::payments))
                .route("/admin/payments.csv", get(admin::payments_csv))
                .route("/admin/content", get(admin::content_index).post(admin::content_create))
                .route("/admin/content/{id}/publish", post(admin::content_publish))
                .route_layer(from_fn(guard::require_admin)),
        )
        .layer(from_fn(security::page_csp));

    let static_dir = config.static_dir.clone();
    let landing = format!("{static_dir}/tomika-korea-landing.html");
    let app = Router::new()
        .merge(sensitive)
        .merge(api)
        .merge(pages)
        .route("/healthz", get(health))
        .route_service("/", ServeFile::new(&landing))
        .nest_service("/static", ServeDir::new(&static_dir))
        .fallback(|| async { AppError::NotFound })
        .layer(from_fn_with_state(state.clone(), csrf::same_origin_guard))
        .layer(auth_layer)
        .layer(from_fn(security::headers))
        .layer(CompressionLayer::new())
        .layer(RequestBodyLimitLayer::new(1024 * 1024))
        .layer(
            TraceLayer::new_for_http().make_span_with(|req: &Request| {
                let request_id = req.headers().get(REQUEST_ID).and_then(|v| v.to_str().ok()).unwrap_or("-");
                tracing::info_span!("http", method = %req.method(), path = %req.uri().path(), request_id = %request_id)
            })
            .on_response(DefaultOnResponse::new().level(tracing::Level::INFO)),
        )
        .layer(PropagateRequestIdLayer::new(REQUEST_ID))
        .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
        .with_state(state);
    Ok(app)
}
