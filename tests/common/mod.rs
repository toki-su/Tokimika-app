#![allow(dead_code)]
//! Test harness: the real router on a fresh `sqlx::test` database, driven with `tower::ServiceExt::oneshot`.

use axum::{
    body::{to_bytes, Body},
    http::{header, Request, Response, StatusCode},
    Router,
};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use sqlx::PgPool;
use tomika_backend::{
    build_app,
    config::Config,
    models::{
        plan::{self, Plan},
        user::{self, Role},
    },
    services::auth::hash_password,
    state::AppState,
};
use tower::ServiceExt;

pub const WEBHOOK_SECRET: &str = "whsec_test_secret";

pub struct TestApp {
    pub router: Router,
    pub pool: PgPool,
    cookie: Option<String>,
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
    pub body: String,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
    pub fn location(&self) -> &str {
        self.headers.get(header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

impl TestApp {
    pub async fn new(pool: PgPool) -> Self {
        let mut config = Config::for_tests(String::new());
        config.stripe_webhook_secret = Some(WEBHOOK_SECRET.into());
        let router = build_app(AppState::new(pool.clone(), config).expect("state")).await.expect("app");
        seed_plans(&pool).await;
        Self { router, pool, cookie: None }
    }

    async fn send(&mut self, mut req: Request<Body>) -> Reply {
        if let Some(cookie) = &self.cookie {
            req.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
        }
        let res: Response<Body> = self.router.clone().oneshot(req).await.expect("response");
        if let Some(set) = res.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()) {
            let pair = set.split(';').next().unwrap_or_default().to_string();
            // An expired cookie (logout) clears the jar.
            self.cookie = if set.contains("Max-Age=0") { None } else { Some(pair) };
        }
        let status = res.status();
        let headers = res.headers().clone();
        let body = String::from_utf8(to_bytes(res.into_body(), 4 * 1024 * 1024).await.unwrap().to_vec()).unwrap_or_default();
        Reply { status, headers, body }
    }

    pub async fn get(&mut self, uri: &str) -> Reply {
        self.send(Request::get(uri).body(Body::empty()).unwrap()).await
    }

    pub async fn post_json(&mut self, uri: &str, body: Value) -> Reply {
        self.send(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    pub async fn post_json_from(&mut self, uri: &str, body: Value, origin: &str) -> Reply {
        self.send(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, origin)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    pub async fn post_form(&mut self, uri: &str, form: &[(&str, &str)]) -> Reply {
        let body = form
            .iter()
            .map(|(k, v)| format!("{k}={}", urlencode(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.send(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    /// CSRF token from any page that renders a form.
    pub async fn csrf(&mut self, page: &str) -> String {
        let html = self.get(page).await.body;
        let marker = "name=\"csrf\" value=\"";
        let start = html.find(marker).expect("csrf field on page") + marker.len();
        html[start..start + html[start..].find('"').unwrap()].to_string()
    }

    pub async fn webhook(&mut self, payload: &Value) -> Reply {
        let body = payload.to_string();
        let signature = sign(&body, time::OffsetDateTime::now_utc().unix_timestamp());
        self.send(
            Request::post("/api/stripe/webhook")
                .header(header::CONTENT_TYPE, "application/json")
                .header("stripe-signature", signature)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    pub async fn webhook_raw(&mut self, body: &str, signature: &str) -> Reply {
        self.send(
            Request::post("/api/stripe/webhook")
                .header(header::CONTENT_TYPE, "application/json")
                .header("stripe-signature", signature)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    /// Registers (via the JSON API) and stays logged in.
    pub async fn register(&mut self, email: &str, password: &str) -> Reply {
        self.post_json("/api/auth/register", serde_json::json!({ "email": email, "password": password })).await
    }

    pub async fn user_with_role(&self, email: &str, password: &str, role: Role) -> uuid::Uuid {
        user::insert(&self.pool, email, &hash_password(password).unwrap(), role).await.unwrap().unwrap().id
    }

    pub async fn login(&mut self, email: &str, password: &str) -> Reply {
        self.post_json("/api/auth/login", serde_json::json!({ "email": email, "password": password })).await
    }
}

/// `Stripe-Signature` header exactly as Stripe computes it.
pub fn sign(payload: &str, timestamp: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(WEBHOOK_SECRET.as_bytes()).unwrap();
    mac.update(format!("{timestamp}.{payload}").as_bytes());
    format!("t={timestamp},v1={}", hex::encode(mac.finalize().into_bytes()))
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn seed_plans(pool: &PgPool) {
    for (id, name, price, interval, stripe) in [
        ("free", "Free", 0, "free", None),
        ("pro_monthly", "Pro (месяц)", 49_000, "month", Some("price_pro_m")),
        ("pro_yearly", "Pro (год)", 390_000, "year", Some("price_pro_y")),
        ("lifetime", "Lifetime", 790_000, "once", Some("price_life")),
    ] {
        plan::upsert(pool, &Plan {
            id: id.into(),
            name: name.into(),
            price_kopecks: price,
            interval: interval.into(),
            stripe_price_id: stripe.map(Into::into),
            features: vec![],
            sort_order: 0,
        })
        .await
        .unwrap();
    }
}
