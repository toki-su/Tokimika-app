use time::OffsetDateTime;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

pub const STATUSES: [&str; 8] = ["active", "trialing", "past_due", "canceled", "unpaid", "incomplete", "incomplete_expired", "paused"];

/// Stripe statuses we store; anything unknown is treated as `incomplete`.
pub fn normalize_status(status: &str) -> &'static str {
    STATUSES.iter().copied().find(|s| *s == status).unwrap_or("incomplete")
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "active" => "активна",
        "trialing" => "пробный период",
        "past_due" => "просрочена оплата",
        "canceled" => "отменена",
        "unpaid" => "не оплачена",
        "incomplete" => "ожидает оплаты",
        "incomplete_expired" => "истекла",
        "paused" => "приостановлена",
        _ => "неизвестно",
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Subscription {
    pub id: Uuid,
    pub user_id: Uuid,
    pub plan_id: String,
    pub plan_name: String,
    pub plan_interval: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub current_period_end: Option<OffsetDateTime>,
    pub cancel_at_period_end: bool,
    pub stripe_subscription_id: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub canceled_at: Option<OffsetDateTime>,
}

/// The subscription that defines the user's plan: an entitled one first, then the newest.
pub async fn current_for_user(pool: &PgPool, user_id: Uuid) -> sqlx::Result<Option<Subscription>> {
    sqlx::query_as!(
        Subscription,
        r#"SELECT s.id, s.user_id, s.plan_id, p.name AS plan_name, p.interval AS plan_interval, s.status,
                  s.current_period_end, s.cancel_at_period_end, s.stripe_subscription_id, s.created_at, s.canceled_at
           FROM subscriptions s JOIN plans p ON p.id = s.plan_id
           WHERE s.user_id = $1
           ORDER BY (s.status IN ('active', 'trialing', 'past_due')) DESC, s.created_at DESC
           LIMIT 1"#,
        user_id
    )
    .fetch_optional(pool)
    .await
}

pub struct Upsert<'a> {
    pub user_id: Uuid,
    pub plan_id: &'a str,
    pub status: &'a str,
    pub current_period_end: Option<OffsetDateTime>,
    pub cancel_at_period_end: bool,
    pub canceled_at: Option<OffsetDateTime>,
    /// Stripe subscription id (`sub_…`), or the Checkout Session id (`cs_…`) for one-time lifetime purchases.
    pub stripe_id: &'a str,
}

/// Idempotent by `stripe_subscription_id`: repeated webhook deliveries update the same row.
pub async fn upsert(pool: &PgPool, u: &Upsert<'_>) -> sqlx::Result<Uuid> {
    sqlx::query_scalar!(
        r#"INSERT INTO subscriptions (id, user_id, plan_id, status, current_period_end, cancel_at_period_end, canceled_at, stripe_subscription_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (stripe_subscription_id) DO UPDATE SET
               plan_id = EXCLUDED.plan_id,
               status = EXCLUDED.status,
               current_period_end = COALESCE(EXCLUDED.current_period_end, subscriptions.current_period_end),
               cancel_at_period_end = EXCLUDED.cancel_at_period_end,
               canceled_at = COALESCE(EXCLUDED.canceled_at, subscriptions.canceled_at),
               updated_at = now()
           RETURNING id"#,
        Uuid::new_v4(),
        u.user_id,
        u.plan_id,
        normalize_status(u.status),
        u.current_period_end,
        u.cancel_at_period_end,
        u.canceled_at,
        u.stripe_id
    )
    .fetch_one(pool)
    .await
}

pub async fn find_by_stripe_id(pool: &PgPool, stripe_id: &str) -> sqlx::Result<Option<Subscription>> {
    sqlx::query_as!(
        Subscription,
        r#"SELECT s.id, s.user_id, s.plan_id, p.name AS plan_name, p.interval AS plan_interval, s.status,
                  s.current_period_end, s.cancel_at_period_end, s.stripe_subscription_id, s.created_at, s.canceled_at
           FROM subscriptions s JOIN plans p ON p.id = s.plan_id WHERE s.stripe_subscription_id = $1"#,
        stripe_id
    )
    .fetch_optional(pool)
    .await
}

pub async fn set_status(pool: &PgPool, stripe_id: &str, status: &str) -> sqlx::Result<bool> {
    let done = sqlx::query!(
        r#"UPDATE subscriptions SET status = $2, updated_at = now(),
               canceled_at = CASE WHEN $2 = 'canceled' THEN COALESCE(canceled_at, now()) ELSE canceled_at END
           WHERE stripe_subscription_id = $1"#,
        stripe_id,
        normalize_status(status)
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

#[derive(Debug, Serialize)]
pub struct SubscriptionListItem {
    pub id: Uuid,
    pub email: String,
    pub plan_name: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub current_period_end: Option<OffsetDateTime>,
    pub cancel_at_period_end: bool,
    pub stripe_subscription_id: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub async fn list(pool: &PgPool, status: Option<&str>, limit: i64, offset: i64) -> sqlx::Result<(Vec<SubscriptionListItem>, i64)> {
    let rows = sqlx::query_as!(
        SubscriptionListItem,
        r#"SELECT s.id, u.email, p.name AS plan_name, s.status, s.current_period_end, s.cancel_at_period_end,
                  s.stripe_subscription_id, s.created_at
           FROM subscriptions s JOIN users u ON u.id = s.user_id JOIN plans p ON p.id = s.plan_id
           WHERE ($1::text IS NULL OR s.status = $1)
           ORDER BY s.created_at DESC LIMIT $2 OFFSET $3"#,
        status,
        limit,
        offset
    )
    .fetch_all(pool)
    .await?;
    let total = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM subscriptions WHERE ($1::text IS NULL OR status = $1)"#, status)
        .fetch_one(pool)
        .await?;
    Ok((rows, total))
}

/// Stripe subscription ids (`sub_…`) to refresh during a manual sync.
pub async fn stripe_ids(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"SELECT stripe_subscription_id AS "id!" FROM subscriptions WHERE stripe_subscription_id LIKE 'sub\_%'"#
    )
    .fetch_all(pool)
    .await
}
