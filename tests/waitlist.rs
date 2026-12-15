mod common;

use axum::http::StatusCode;
use common::TestApp;
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test(migrations = "./migrations")]
async fn waitlist_accepts_valid_email_once(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let r = app.post_json("/api/waitlist", json!({ "email": "  Fan@Example.COM ", "source": "landing" })).await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(r.json(), json!({ "ok": true }));
    // Same address again: same answer, no duplicate row.
    let again = app.post_json("/api/waitlist", json!({ "email": "fan@example.com" })).await;
    assert_eq!(again.status, StatusCode::CREATED);
    let rows: Vec<(String, Option<String>)> = sqlx::query_as("SELECT email, source FROM waitlist").fetch_all(&pool).await.unwrap();
    assert_eq!(rows, vec![("fan@example.com".to_string(), Some("landing".to_string()))]);
}

#[sqlx::test(migrations = "./migrations")]
async fn waitlist_rejects_invalid_input(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let bad = app.post_json("/api/waitlist", json!({ "email": "not-an-email" })).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad.json()["code"], "validation_failed");
    assert_eq!(bad.json()["fields"]["email"][0], "email");
    let long_source = app.post_json("/api/waitlist", json!({ "email": "a@b.co", "source": "x".repeat(65) })).await;
    assert_eq!(long_source.status, StatusCode::UNPROCESSABLE_ENTITY);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM waitlist").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn cross_origin_and_form_posts_are_refused(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    let r = app.post_json_from("/api/waitlist", json!({ "email": "a@b.co" }), "https://evil.example").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let same = app.post_json_from("/api/waitlist", json!({ "email": "a@b.co" }), "http://localhost:3000").await;
    assert_eq!(same.status, StatusCode::CREATED);
    // A cross-site HTML form cannot send JSON: a form body is rejected.
    let form = app.post_form("/api/waitlist", &[("email", "c@d.co")]).await;
    assert_eq!(form.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}
