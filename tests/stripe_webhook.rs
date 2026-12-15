mod common;

use axum::http::StatusCode;
use common::{sign, TestApp};
use serde_json::{json, Value};
use sqlx::PgPool;
use tomika_backend::models::user::Role;
use uuid::Uuid;

fn event(kind: &str, object: Value) -> Value {
    json!({ "id": format!("evt_{}", Uuid::new_v4().simple()), "object": "event", "type": kind, "api_version": "2025-08-27", "created": 1_765_000_000, "livemode": false, "data": { "object": object } })
}

async fn member(app: &TestApp) -> Uuid {
    let id = app.user_with_role("buyer@example.com", "buyer-password", Role::Member).await;
    sqlx::query("UPDATE users SET stripe_customer_id = 'cus_123' WHERE id = $1").bind(id).execute(&app.pool).await.unwrap();
    id
}

async fn sub_row(pool: &PgPool) -> (String, String, Option<i64>, bool) {
    sqlx::query_as("SELECT plan_id, status, extract(epoch FROM current_period_end)::bigint, canceled_at IS NOT NULL FROM subscriptions")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn signature_is_required_and_checked(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let payload = event("invoice.paid", json!({ "id": "in_1" })).to_string();
    let missing = app.webhook_raw(&payload, "").await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    let forged = app.webhook_raw(&payload, "t=1765000000,v1=deadbeef").await;
    assert_eq!(forged.status, StatusCode::BAD_REQUEST);
    let stale = app.webhook_raw(&payload, &sign(&payload, time::OffsetDateTime::now_utc().unix_timestamp() - 3600)).await;
    assert_eq!(stale.status, StatusCode::BAD_REQUEST, "replays older than 5 minutes are refused");
    let tampered = sign(&payload, time::OffsetDateTime::now_utc().unix_timestamp());
    let body = payload.replace("in_1", "in_2");
    assert_eq!(app.webhook_raw(&body, &tampered).await.status, StatusCode::BAD_REQUEST);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payments").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn subscription_lifecycle(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let user_id = member(&app).await;

    // checkout.session.completed → active Pro monthly
    let r = app.webhook(&event("checkout.session.completed", json!({
        "id": "cs_test_1", "object": "checkout.session", "mode": "subscription", "payment_status": "paid",
        "customer": "cus_123", "subscription": "sub_1", "client_reference_id": user_id.to_string(),
        "metadata": { "user_id": user_id.to_string(), "plan_id": "pro_monthly" }
    }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(sub_row(&pool).await, ("pro_monthly".into(), "active".into(), None, false));

    // customer.subscription.updated: switched to yearly, period end in the new (2025+) item location
    let r = app.webhook(&event("customer.subscription.updated", json!({
        "id": "sub_1", "object": "subscription", "status": "active", "customer": "cus_123", "cancel_at_period_end": true,
        "items": { "object": "list", "data": [ { "id": "si_1", "current_period_end": 1_800_000_000, "price": { "id": "price_pro_y" } } ] },
        "metadata": {}
    }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(sub_row(&pool).await, ("pro_yearly".into(), "active".into(), Some(1_800_000_000), false));
    let cancel_flag: bool = sqlx::query_scalar("SELECT cancel_at_period_end FROM subscriptions").fetch_one(&pool).await.unwrap();
    assert!(cancel_flag);

    // invoice.paid → payment in kopecks; the same event delivered twice gives one row
    let paid = event("invoice.paid", json!({
        "id": "in_1", "object": "invoice", "customer": "cus_123", "subscription": "sub_1", "amount_paid": 390000, "currency": "rub",
        "status_transitions": { "paid_at": 1_765_000_100 }, "lines": { "data": [ { "price": { "id": "price_pro_y" } } ] }
    }));
    assert_eq!(app.webhook(&paid).await.status, StatusCode::OK);
    assert_eq!(app.webhook(&paid).await.status, StatusCode::OK);
    let payments: Vec<(i64, String, String, Option<String>)> = sqlx::query_as("SELECT amount_kopecks, status, currency, plan_id FROM payments").fetch_all(&pool).await.unwrap();
    assert_eq!(payments, vec![(390000, "paid".into(), "rub".into(), Some("pro_yearly".into()))]);

    // invoice.payment_failed (new API shape: subscription under parent) → past_due + failed payment
    let r = app.webhook(&event("invoice.payment_failed", json!({
        "id": "in_2", "object": "invoice", "customer": "cus_123", "amount_due": 390000, "currency": "rub",
        "parent": { "subscription_details": { "subscription": "sub_1" } },
        "lines": { "data": [ { "pricing": { "price_details": { "price": "price_pro_y" } } } ] }
    }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(sub_row(&pool).await.1, "past_due");
    let failed: (String, Option<String>) = sqlx::query_as("SELECT status, plan_id FROM payments WHERE stripe_invoice_id = 'in_2'").fetch_one(&pool).await.unwrap();
    assert_eq!(failed, ("failed".into(), Some("pro_yearly".into())));

    // A late invoice.paid for the failed invoice turns it into paid.
    let r = app.webhook(&event("invoice.paid", json!({ "id": "in_2", "object": "invoice", "customer": "cus_123", "amount_paid": 390000, "currency": "rub" }))).await;
    assert_eq!(r.status, StatusCode::OK);
    let status: String = sqlx::query_scalar("SELECT status FROM payments WHERE stripe_invoice_id = 'in_2'").fetch_one(&pool).await.unwrap();
    assert_eq!(status, "paid");

    // customer.subscription.deleted → canceled with a cancellation date
    let r = app.webhook(&event("customer.subscription.deleted", json!({ "id": "sub_1", "object": "subscription", "status": "canceled", "customer": "cus_123" }))).await;
    assert_eq!(r.status, StatusCode::OK);
    let (_, status, _, canceled) = sub_row(&pool).await;
    assert_eq!((status.as_str(), canceled), ("canceled", true));

    // The account API reflects it: back to Free.
    app.login("buyer@example.com", "buyer-password").await;
    let me = app.get("/api/account").await.json();
    assert_eq!(me["plan"], "free");
    assert_eq!(me["subscription"]["status"], "canceled");
    assert_eq!(me["payments_total"], 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn lifetime_purchase_and_unknown_events(pool: PgPool) {
    let mut app = TestApp::new(pool.clone()).await;
    let user_id = member(&app).await;
    let r = app.webhook(&event("checkout.session.completed", json!({
        "id": "cs_life", "object": "checkout.session", "mode": "payment", "payment_status": "paid", "amount_total": 790000,
        "currency": "rub", "customer": "cus_123", "created": 1_765_000_000,
        "metadata": { "user_id": user_id.to_string(), "plan_id": "lifetime" }
    }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(sub_row(&pool).await.1, "active");
    let p: (i64, String) = sqlx::query_as("SELECT amount_kopecks, plan_id FROM payments").fetch_one(&pool).await.unwrap();
    assert_eq!(p, (790000, "lifetime".into()));

    let other = app.webhook(&event("customer.created", json!({ "id": "cus_999" }))).await;
    assert_eq!(other.status, StatusCode::OK, "unhandled types are acknowledged");
    let stranger = app.webhook(&event("invoice.paid", json!({ "id": "in_x", "customer": "cus_unknown", "amount_paid": 100 }))).await;
    assert_eq!(stranger.status, StatusCode::OK, "events for unknown customers are acknowledged, not retried forever");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payments").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn checkout_validates_plan_and_needs_stripe(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    let anon = app.post_json("/api/stripe/checkout", json!({ "price_id": "price_pro_m", "mode": "subscription" })).await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
    app.register("buyer@example.com", "buyer-password").await;
    let unknown = app.post_json("/api/stripe/checkout", json!({ "price_id": "price_someone_else", "mode": "subscription" })).await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    let wrong_mode = app.post_json("/api/stripe/checkout", json!({ "price_id": "price_life", "mode": "subscription" })).await;
    assert_eq!(wrong_mode.status, StatusCode::BAD_REQUEST);
    // Valid request, but this test server has no STRIPE_SECRET_KEY.
    let disabled = app.post_json("/api/stripe/checkout", json!({ "price_id": "price_pro_m", "mode": "subscription" })).await;
    assert_eq!(disabled.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(disabled.json()["code"], "stripe_disabled");
}
