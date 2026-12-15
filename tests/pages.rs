mod common;

use axum::http::StatusCode;
use common::TestApp;
use sqlx::PgPool;
use tomika_backend::models::user::Role;

#[sqlx::test(migrations = "./migrations")]
async fn public_pages_render(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    let pricing = app.get("/pricing").await;
    assert_eq!(pricing.status, StatusCode::OK);
    assert!(pricing.body.contains("Выбери свой темп"));
    assert!(pricing.body.contains("490 ₽") && pricing.body.contains("3\u{202f}900 ₽") && pricing.body.contains("7\u{202f}900 ₽"));
    assert!(pricing.body.contains("−34%"), "yearly saving computed from prices");
    assert!(pricing.body.contains("Оплата скоро"), "no Stripe key → no checkout button");
    let csp = pricing.headers.get("content-security-policy").unwrap().to_str().unwrap();
    assert!(csp.contains("script-src 'self'"));
    assert_eq!(app.get("/login").await.status, StatusCode::OK);
    assert_eq!(app.get("/healthz").await.status, StatusCode::OK);
    assert_eq!(app.get("/nope").await.status, StatusCode::NOT_FOUND);
    assert!(app.get("/").await.headers.get("x-request-id").is_some());
}

#[sqlx::test(migrations = "./migrations")]
async fn admin_pages_and_csv(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let owner = app.user_with_role("owner@example.com", "owner-password", Role::Owner).await;
    sqlx::query("INSERT INTO payments (id, user_id, plan_id, amount_kopecks, status, stripe_invoice_id, paid_at) VALUES (gen_random_uuid(), $1, 'pro_monthly', 49000, 'paid', 'in_csv', now())")
        .bind(owner).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO subscriptions (id, user_id, plan_id, status) VALUES (gen_random_uuid(), $1, 'pro_monthly', 'active')")
        .bind(owner).execute(&pool).await.unwrap();
    app.login("owner@example.com", "owner-password").await;
    for page in ["/admin", "/admin/users?q=OWNER&role=OWNER&page=1", "/admin/subscriptions?status=active", "/admin/payments?status=paid", "/admin/content", "/account"] {
        let r = app.get(page).await;
        assert_eq!(r.status, StatusCode::OK, "{page}: {}", &r.body[..r.body.len().min(200)]);
    }
    let dash = app.get("/admin").await.body;
    assert!(dash.contains("490 ₽"), "MRR of one monthly subscription");
    let csv = app.get("/admin/payments.csv").await;
    assert_eq!(csv.headers.get("content-type").unwrap(), "text/csv; charset=utf-8");
    assert!(csv.body.contains("owner@example.com,Pro (месяц),490.00,rub,paid,in_csv"));
    let stats = app.get("/api/admin/stats").await.json();
    assert_eq!(stats["kpis"]["mrr_kopecks"], 49000);
    assert_eq!(stats["mrr"].as_array().unwrap().len(), 12);
}

#[sqlx::test(migrations = "./migrations")]
async fn content_admin_and_public_api(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    app.user_with_role("owner@example.com", "owner-password", Role::Owner).await;
    app.login("owner@example.com", "owner-password").await;
    let token = app.csrf("/admin/content").await;
    let bad = app.post_form("/admin/content", &[("title", "Hi"), ("slug", "Bad Slug"), ("csrf", &token)]).await;
    assert!(bad.body.contains("латиница, цифры и дефисы"));
    let ok = app.post_form("/admin/content", &[("title", "Первый пост"), ("slug", "first-post"), ("body", "Текст"), ("csrf", &token)]).await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER);
    assert_eq!(app.get("/api/content/first-post").await.status, StatusCode::NOT_FOUND, "drafts are not public");
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM content").fetch_one(&app.pool).await.unwrap();
    app.post_form(&format!("/admin/content/{id}/publish"), &[("published", "true"), ("csrf", &token)]).await;
    let item = app.get("/api/content/first-post").await;
    assert_eq!(item.status, StatusCode::OK);
    assert_eq!(item.json()["title"], "Первый пост");
}
