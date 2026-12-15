mod common;

use axum::http::StatusCode;
use common::TestApp;
use serde_json::json;
use sqlx::PgPool;
use tomika_backend::models::user::Role;

#[sqlx::test(migrations = "./migrations")]
async fn register_logs_in_and_hashes_password(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let r = app.register("Learner@Example.com", "long-enough-pw").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.json()["user"]["email"], "learner@example.com");
    assert_eq!(r.json()["user"]["role"], "MEMBER");
    assert!(r.json()["user"].get("password_hash").is_none(), "hash never leaves the server");
    let cookie = r.headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"));

    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users").fetch_one(&pool).await.unwrap();
    assert!(hash.starts_with("$argon2id$"));

    let me = app.get("/api/account").await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.json()["plan"], "free");
    assert_eq!(me.json()["subscription"], json!(null));
}

#[sqlx::test(migrations = "./migrations")]
async fn duplicate_and_invalid_registration(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    assert_eq!(app.register("a@example.com", "long-enough-pw").await.status, StatusCode::CREATED);
    let dup = app.register("A@EXAMPLE.com", "another-password").await;
    assert_eq!(dup.status, StatusCode::CONFLICT);
    let short = app.register("b@example.com", "short").await;
    assert_eq!(short.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(short.json()["fields"]["password"][0], "length");
}

#[sqlx::test(migrations = "./migrations")]
async fn login_logout_and_wrong_password(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    app.user_with_role("m@example.com", "correct-password", Role::Member).await;
    let wrong = app.login("m@example.com", "nope-nope").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.json()["code"], "invalid_credentials");
    let unknown = app.login("ghost@example.com", "whatever-pw").await;
    assert_eq!(unknown.json()["code"], "invalid_credentials", "same answer for unknown email");

    assert_eq!(app.login("M@example.com", "correct-password").await.status, StatusCode::OK);
    assert_eq!(app.get("/api/account").await.status, StatusCode::OK);
    assert_eq!(app.post_json("/api/auth/logout", json!({})).await.status, StatusCode::NO_CONTENT);
    assert_eq!(app.get("/api/account").await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "./migrations")]
async fn blocked_user_is_logged_out_and_cannot_log_in(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let id = app.user_with_role("b@example.com", "correct-password", Role::Member).await;
    assert_eq!(app.login("b@example.com", "correct-password").await.status, StatusCode::OK);
    sqlx::query("UPDATE users SET blocked_at = now() WHERE id = $1").bind(id).execute(&pool).await.unwrap();
    assert_eq!(app.get("/api/account").await.status, StatusCode::UNAUTHORIZED, "existing session ends");
    assert_eq!(app.login("b@example.com", "correct-password").await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "./migrations")]
async fn admin_routes_require_admin_role(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    // Anonymous: API 401, pages redirect to /login.
    assert_eq!(app.get("/api/admin/stats").await.status, StatusCode::UNAUTHORIZED);
    let page = app.get("/admin/users").await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert_eq!(page.location(), "/login?next=/admin/users");
    // MEMBER: 403.
    app.register("member@example.com", "long-enough-pw").await;
    assert_eq!(app.get("/api/admin/stats").await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get("/admin").await.status, StatusCode::FORBIDDEN);
    // ADMIN: allowed.
    let mut admin = TestApp::new(app.pool.clone()).await;
    admin.user_with_role("admin@example.com", "admin-password", Role::Admin).await;
    admin.login("admin@example.com", "admin-password").await;
    assert_eq!(admin.get("/api/admin/stats").await.status, StatusCode::OK);
    let html = admin.get("/admin").await;
    assert_eq!(html.status, StatusCode::OK);
    assert!(html.headers.get("content-security-policy").is_some());
}

#[sqlx::test(migrations = "./migrations")]
async fn only_owner_changes_roles_and_last_owner_stays(pool: PgPool) {
    let mut admin = TestApp::new(pool.clone()).await;
    let owner_id = admin.user_with_role("owner@example.com", "owner-password", Role::Owner).await;
    let member_id = admin.user_with_role("m@example.com", "member-password", Role::Member).await;
    admin.user_with_role("admin@example.com", "admin-password", Role::Admin).await;
    admin.login("admin@example.com", "admin-password").await;
    let denied = admin.post_json(&format!("/api/admin/users/{member_id}/role"), json!({ "role": "ADMIN" })).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);

    let mut owner = TestApp::new(pool.clone()).await;
    owner.login("owner@example.com", "owner-password").await;
    let ok = owner.post_json(&format!("/api/admin/users/{member_id}/role"), json!({ "role": "ADMIN" })).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1").bind(member_id).fetch_one(&pool).await.unwrap();
    assert_eq!(role, "ADMIN");
    let own = owner.post_json(&format!("/api/admin/users/{owner_id}/role"), json!({ "role": "MEMBER" })).await;
    assert_eq!(own.status, StatusCode::BAD_REQUEST, "an owner cannot demote themselves");
    let bogus = owner.post_json(&format!("/api/admin/users/{member_id}/role"), json!({ "role": "ROOT" })).await;
    assert_eq!(bogus.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "./migrations")]
async fn admin_block_rules(pool: PgPool) {
    let mut admin = TestApp::new(pool.clone()).await;
    let owner_id = admin.user_with_role("owner@example.com", "owner-password", Role::Owner).await;
    let member_id = admin.user_with_role("m@example.com", "member-password", Role::Member).await;
    let admin_id = admin.user_with_role("admin@example.com", "admin-password", Role::Admin).await;
    admin.login("admin@example.com", "admin-password").await;
    assert_eq!(admin.post_json(&format!("/api/admin/users/{owner_id}/block"), json!({ "blocked": true })).await.status, StatusCode::FORBIDDEN);
    assert_eq!(admin.post_json(&format!("/api/admin/users/{admin_id}/block"), json!({ "blocked": true })).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(admin.post_json(&format!("/api/admin/users/{member_id}/block"), json!({ "blocked": true })).await.status, StatusCode::OK);
    let blocked: bool = sqlx::query_scalar("SELECT blocked_at IS NOT NULL FROM users WHERE id = $1").bind(member_id).fetch_one(&pool).await.unwrap();
    assert!(blocked);
}

#[sqlx::test(migrations = "./migrations")]
async fn html_forms_require_csrf_token(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    app.user_with_role("m@example.com", "member-password", Role::Member).await;
    let without = app.post_form("/login", &[("email", "m@example.com"), ("password", "member-password")]).await;
    assert_eq!(without.status, StatusCode::FORBIDDEN);
    let token = app.csrf("/login").await;
    let wrong = app.post_form("/login", &[("email", "m@example.com"), ("password", "member-password"), ("csrf", "forged")]).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let ok = app.post_form("/login", &[("email", "m@example.com"), ("password", "member-password"), ("csrf", &token), ("next", "//evil.example")]).await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER);
    assert_eq!(ok.location(), "/account", "open redirect is neutralised");
    assert_eq!(app.get("/account").await.status, StatusCode::OK);
}

#[sqlx::test(migrations = "./migrations")]
async fn register_form_shows_errors_inline(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    let token = app.csrf("/register").await;
    let r = app.post_form("/register", &[("email", "x@example.com"), ("password", "short"), ("csrf", &token)]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Пароль должен быть от 8 до 128 символов"));
    let r = app.post_form("/register", &[("email", "x@example.com"), ("password", "long-enough-pw"), ("csrf", &token), ("next", "/pricing")]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.location(), "/pricing");
}
