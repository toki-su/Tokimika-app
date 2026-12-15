//! Stripe: Checkout, Billing Portal, webhook handling and manual status sync.
//!
//! Webhook payloads are verified with `stripe::Webhook::construct_event`
//! (HMAC-SHA256 signature + 5-minute timestamp tolerance). The handler then
//! reads the few fields it needs from the raw JSON. This keeps webhooks working
//! when Stripe's API version adds or moves fields that the typed models of
//! async-stripe 0.41 do not know yet: a signature-valid event whose object no
//! longer matches those models is still processed instead of being rejected.

use std::collections::HashMap;

use time::OffsetDateTime;
use serde_json::Value;
use stripe::{
    BillingPortalSession, CheckoutSession, CheckoutSessionMode, CreateBillingPortalSession, CreateCheckoutSession,
    CreateCheckoutSessionLineItems, CreateCheckoutSessionSubscriptionData, CreateCustomer, Customer, CustomerId,
    SubscriptionId, Webhook, WebhookError,
};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{
        payment::{self, NewPayment},
        plan::{self, Plan},
        subscription::{self, Upsert},
        user::{self, User},
    },
    state::AppState,
};

// ---------------------------------------------------------------------------
// Checkout and Billing Portal

async fn ensure_customer(state: &AppState, user: &User) -> AppResult<CustomerId> {
    if let Some(id) = &user.stripe_customer_id {
        return id.parse().map_err(|_| AppError::Internal(anyhow::anyhow!("stored customer id is invalid")));
    }
    let client = state.stripe()?;
    let metadata = HashMap::from([("user_id".to_string(), user.id.to_string())]);
    let customer = Customer::create(
        client,
        CreateCustomer { email: Some(&user.email), metadata: Some(metadata), ..Default::default() },
    )
    .await?;
    user::set_stripe_customer(&state.pool, user.id, customer.id.as_str()).await?;
    Ok(customer.id)
}

/// Creates a Checkout Session for a plan and returns its URL.
pub async fn create_checkout(state: &AppState, user: &User, plan: &Plan) -> AppResult<String> {
    let client = state.stripe()?;
    let price = plan
        .stripe_price_id
        .clone()
        .ok_or_else(|| AppError::BadRequest("У тарифа нет цены в Stripe".into()))?;
    let customer = ensure_customer(state, user).await?;
    let metadata = HashMap::from([
        ("user_id".to_string(), user.id.to_string()),
        ("plan_id".to_string(), plan.id.clone()),
    ]);
    let user_id = user.id.to_string();
    let mut params = CreateCheckoutSession::new();
    params.customer = Some(customer);
    params.client_reference_id = Some(&user_id);
    params.success_url = Some(&state.config.stripe_success_url);
    params.cancel_url = Some(&state.config.stripe_cancel_url);
    params.line_items = Some(vec![CreateCheckoutSessionLineItems { price: Some(price), quantity: Some(1), ..Default::default() }]);
    params.metadata = Some(metadata.clone());
    params.mode = Some(match plan.checkout_mode() {
        Some("subscription") => {
            params.subscription_data = Some(CreateCheckoutSessionSubscriptionData { metadata: Some(metadata), ..Default::default() });
            CheckoutSessionMode::Subscription
        }
        Some("payment") => CheckoutSessionMode::Payment,
        _ => return Err(AppError::BadRequest("Этот тариф не оплачивается".into())),
    });
    let session = CheckoutSession::create(client, params).await?;
    session.url.ok_or_else(|| AppError::Stripe("Stripe не вернул ссылку на оплату".into()))
}

/// Billing Portal URL for managing the subscription and payment method.
pub async fn create_portal(state: &AppState, user: &User) -> AppResult<String> {
    let client = state.stripe()?;
    let customer = user
        .stripe_customer_id
        .as_deref()
        .ok_or_else(|| AppError::BadRequest("Подписка ещё не оформлялась".into()))?
        .parse::<CustomerId>()
        .map_err(|_| AppError::Internal(anyhow::anyhow!("stored customer id is invalid")))?;
    let mut params = CreateBillingPortalSession::new(customer);
    params.return_url = Some(&state.config.stripe_portal_return_url);
    Ok(BillingPortalSession::create(client, params).await?.url)
}

// ---------------------------------------------------------------------------
// Webhook

/// Verifies the `Stripe-Signature` header against the raw body.
pub fn verify_webhook(payload: &str, signature: &str, secret: &str) -> AppResult<()> {
    match Webhook::construct_event(payload, signature, secret) {
        Ok(_) => Ok(()),
        // Signature and timestamp were valid; only the typed model is older than the payload.
        Err(WebhookError::BadParse(error)) => {
            tracing::debug!(%error, "stripe event does not match async-stripe models; handling raw JSON");
            Ok(())
        }
        Err(error) => {
            tracing::warn!(%error, "stripe webhook rejected");
            Err(AppError::BadRequest("Недействительная подпись Stripe".into()))
        }
    }
}

fn s<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(v, |acc, key| acc.get(*key)).and_then(Value::as_str).filter(|s| !s.is_empty())
}
fn n(v: &Value, path: &[&str]) -> Option<i64> {
    path.iter().try_fold(v, |acc, key| acc.get(*key)).and_then(Value::as_i64)
}
fn ts(v: &Value, path: &[&str]) -> Option<OffsetDateTime> {
    n(v, path).and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok())
}
/// `customer` / `subscription` can be an id string or an expanded object.
fn id_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    match v.get(key)? {
        Value::String(id) => Some(id.as_str()),
        Value::Object(obj) => obj.get("id").and_then(Value::as_str),
        _ => None,
    }
}
fn first_line(v: &Value, list: &str) -> Option<Value> {
    v.get(list)?.get("data")?.as_array()?.first().cloned()
}

/// User from metadata / client_reference_id, falling back to the Stripe customer.
async fn resolve_user(state: &AppState, obj: &Value) -> AppResult<Option<User>> {
    let from_meta = s(obj, &["metadata", "user_id"])
        .or_else(|| s(obj, &["client_reference_id"]))
        .or_else(|| s(obj, &["subscription_details", "metadata", "user_id"]))
        .or_else(|| s(obj, &["parent", "subscription_details", "metadata", "user_id"]))
        .and_then(|id| Uuid::parse_str(id).ok());
    if let Some(id) = from_meta {
        if let Some(found) = user::find_by_id(&state.pool, id).await? {
            if found.stripe_customer_id.is_none() {
                if let Some(customer) = id_of(obj, "customer") {
                    user::set_stripe_customer(&state.pool, found.id, customer).await?;
                }
            }
            return Ok(Some(found));
        }
    }
    match id_of(obj, "customer") {
        Some(customer) => Ok(user::find_by_customer(&state.pool, customer).await?),
        None => Ok(None),
    }
}

/// Plan from metadata or from the price of the first item / invoice line.
async fn resolve_plan(state: &AppState, obj: &Value) -> AppResult<Option<Plan>> {
    if let Some(id) = s(obj, &["metadata", "plan_id"]) {
        if let Some(p) = plan::by_id(&state.pool, id).await? {
            return Ok(Some(p));
        }
    }
    let price = first_line(obj, "items")
        .or_else(|| first_line(obj, "lines"))
        .and_then(|line| {
            s(&line, &["price", "id"])
                .or_else(|| s(&line, &["pricing", "price_details", "price"]))
                .or_else(|| s(&line, &["price"]))
                .map(str::to_string)
        });
    match price {
        Some(price) => Ok(plan::by_stripe_price(&state.pool, &price).await?),
        None => Ok(None),
    }
}

fn period_end(obj: &Value) -> Option<OffsetDateTime> {
    // API versions up to 2025-03 put it on the subscription, newer ones on each item.
    ts(obj, &["current_period_end"]).or_else(|| first_line(obj, "items").and_then(|item| ts(&item, &["current_period_end"])))
}

fn invoice_subscription(obj: &Value) -> Option<&str> {
    id_of(obj, "subscription").or_else(|| s(obj, &["parent", "subscription_details", "subscription"]))
}

/// Applies one verified event. Returns a short description for the log.
pub async fn handle_event(state: &AppState, event: &Value) -> AppResult<String> {
    let kind = s(event, &["type"]).unwrap_or_default();
    let obj = event.get("data").and_then(|d| d.get("object")).cloned().unwrap_or(Value::Null);
    match kind {
        "checkout.session.completed" => checkout_completed(state, &obj).await,
        "customer.subscription.created" | "customer.subscription.updated" => subscription_changed(state, &obj).await,
        "customer.subscription.deleted" => subscription_deleted(state, &obj).await,
        "invoice.paid" => invoice_paid(state, &obj).await,
        "invoice.payment_failed" => invoice_failed(state, &obj).await,
        other => Ok(format!("ignored {other}")),
    }
}

async fn checkout_completed(state: &AppState, obj: &Value) -> AppResult<String> {
    let Some(user) = resolve_user(state, obj).await? else {
        return Ok("checkout without a known user".into());
    };
    let Some(plan) = resolve_plan(state, obj).await? else {
        return Ok("checkout for an unknown plan".into());
    };
    let paid = matches!(s(obj, &["payment_status"]), Some("paid" | "no_payment_required"));
    match s(obj, &["mode"]) {
        Some("subscription") => {
            let Some(sub_id) = id_of(obj, "subscription") else { return Ok("subscription checkout without subscription id".into()) };
            // Keep a status already set by an earlier customer.subscription.* event.
            let status = match subscription::find_by_stripe_id(&state.pool, sub_id).await? {
                Some(existing) => existing.status,
                None => if paid { "active".into() } else { "incomplete".into() },
            };
            subscription::upsert(&state.pool, &Upsert {
                user_id: user.id, plan_id: &plan.id, status: &status, current_period_end: None,
                cancel_at_period_end: false, canceled_at: None, stripe_id: sub_id,
            }).await?;
            Ok(format!("subscription {sub_id} for {}", user.id))
        }
        Some("payment") => {
            let session_id = s(obj, &["id"]).unwrap_or_default();
            subscription::upsert(&state.pool, &Upsert {
                user_id: user.id, plan_id: &plan.id, status: if paid { "active" } else { "incomplete" },
                current_period_end: None, cancel_at_period_end: false, canceled_at: None, stripe_id: session_id,
            }).await?;
            if paid {
                payment::upsert(&state.pool, &NewPayment {
                    user_id: user.id, plan_id: Some(&plan.id),
                    amount_kopecks: n(obj, &["amount_total"]).unwrap_or(plan.price_kopecks),
                    currency: s(obj, &["currency"]).unwrap_or("rub"), status: "paid",
                    stripe_id: session_id, paid_at: ts(obj, &["created"]).or_else(|| Some(OffsetDateTime::now_utc())),
                }).await?;
            }
            Ok(format!("one-time purchase {session_id} for {}", user.id))
        }
        other => Ok(format!("checkout mode {other:?} ignored")),
    }
}

async fn subscription_changed(state: &AppState, obj: &Value) -> AppResult<String> {
    let Some(sub_id) = s(obj, &["id"]) else { return Ok("subscription without id".into()) };
    let existing = subscription::find_by_stripe_id(&state.pool, sub_id).await?;
    let user_id = match &existing {
        Some(sub) => sub.user_id,
        None => match resolve_user(state, obj).await? {
            Some(u) => u.id,
            None => return Ok(format!("subscription {sub_id} for an unknown customer")),
        },
    };
    let plan_id = match resolve_plan(state, obj).await? {
        Some(p) => p.id,
        None => match &existing {
            Some(sub) => sub.plan_id.clone(),
            None => return Ok(format!("subscription {sub_id} for an unknown price")),
        },
    };
    let status = s(obj, &["status"]).unwrap_or("incomplete");
    subscription::upsert(&state.pool, &Upsert {
        user_id, plan_id: &plan_id, status,
        current_period_end: period_end(obj),
        cancel_at_period_end: obj.get("cancel_at_period_end").and_then(Value::as_bool).unwrap_or(false),
        canceled_at: ts(obj, &["canceled_at"]),
        stripe_id: sub_id,
    }).await?;
    Ok(format!("subscription {sub_id} → {status}"))
}

async fn subscription_deleted(state: &AppState, obj: &Value) -> AppResult<String> {
    let Some(sub_id) = s(obj, &["id"]) else { return Ok("subscription without id".into()) };
    if subscription::find_by_stripe_id(&state.pool, sub_id).await?.is_some() {
        subscription::set_status(&state.pool, sub_id, "canceled").await?;
        Ok(format!("subscription {sub_id} → canceled"))
    } else {
        // Unknown locally (e.g. created before the webhook was configured): record it as canceled.
        subscription_changed(state, &{
            let mut o = obj.clone();
            o["status"] = Value::from("canceled");
            o
        })
        .await
    }
}

async fn invoice_paid(state: &AppState, obj: &Value) -> AppResult<String> {
    let Some(invoice_id) = s(obj, &["id"]) else { return Ok("invoice without id".into()) };
    let Some(user) = resolve_user(state, obj).await? else { return Ok(format!("invoice {invoice_id} for an unknown customer")) };
    let plan = resolve_plan(state, obj).await?;
    payment::upsert(&state.pool, &NewPayment {
        user_id: user.id,
        plan_id: plan.as_ref().map(|p| p.id.as_str()),
        amount_kopecks: n(obj, &["amount_paid"]).unwrap_or(0),
        currency: s(obj, &["currency"]).unwrap_or("rub"),
        status: "paid",
        stripe_id: invoice_id,
        paid_at: ts(obj, &["status_transitions", "paid_at"]).or_else(|| Some(OffsetDateTime::now_utc())),
    }).await?;
    Ok(format!("invoice {invoice_id} paid"))
}

async fn invoice_failed(state: &AppState, obj: &Value) -> AppResult<String> {
    let Some(invoice_id) = s(obj, &["id"]) else { return Ok("invoice without id".into()) };
    let Some(user) = resolve_user(state, obj).await? else { return Ok(format!("invoice {invoice_id} for an unknown customer")) };
    let plan = resolve_plan(state, obj).await?;
    payment::upsert(&state.pool, &NewPayment {
        user_id: user.id,
        plan_id: plan.as_ref().map(|p| p.id.as_str()),
        amount_kopecks: n(obj, &["amount_due"]).unwrap_or(0),
        currency: s(obj, &["currency"]).unwrap_or("rub"),
        status: "failed",
        stripe_id: invoice_id,
        paid_at: None,
    }).await?;
    if let Some(sub_id) = invoice_subscription(obj) {
        subscription::set_status(&state.pool, sub_id, "past_due").await?;
    }
    state.mailer.payment_failed(&user.email);
    Ok(format!("invoice {invoice_id} failed"))
}

// ---------------------------------------------------------------------------
// Manual sync from the admin panel

#[derive(Debug, Default, serde::Serialize)]
pub struct SyncReport {
    pub checked: usize,
    pub updated: usize,
    pub failed: usize,
}

/// Re-reads every stored Stripe subscription and updates status, period end and cancellation.
pub async fn sync_subscriptions(state: &AppState) -> AppResult<SyncReport> {
    let client = state.stripe()?;
    let mut report = SyncReport::default();
    for id in subscription::stripe_ids(&state.pool).await? {
        report.checked += 1;
        let Ok(sub_id) = id.parse::<SubscriptionId>() else { report.failed += 1; continue };
        match stripe::Subscription::retrieve(client, &sub_id, &[]).await {
            Ok(remote) => {
                let Some(local) = subscription::find_by_stripe_id(&state.pool, &id).await? else { continue };
                let price = remote.items.data.first().and_then(|item| item.price.as_ref()).map(|p| p.id.to_string());
                let plan_id = match price {
                    Some(price) => plan::by_stripe_price(&state.pool, &price).await?.map(|p| p.id).unwrap_or(local.plan_id.clone()),
                    None => local.plan_id.clone(),
                };
                subscription::upsert(&state.pool, &Upsert {
                    user_id: local.user_id,
                    plan_id: &plan_id,
                    status: remote.status.as_str(),
                    current_period_end: OffsetDateTime::from_unix_timestamp(remote.current_period_end).ok(),
                    cancel_at_period_end: remote.cancel_at_period_end,
                    canceled_at: remote.canceled_at.and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok()),
                    stripe_id: &id,
                }).await?;
                report.updated += 1;
            }
            Err(error) => {
                tracing::warn!(subscription = %id, %error, "stripe sync failed");
                report.failed += 1;
            }
        }
    }
    Ok(report)
}
