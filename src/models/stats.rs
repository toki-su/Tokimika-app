//! Admin dashboard metrics. All money values are kopecks.

use time::OffsetDateTime;
use serde::Serialize;
use sqlx::PgPool;

#[derive(Debug, Serialize)]
pub struct Kpis {
    /// Monthly recurring revenue now: active and past-due recurring subscriptions,
    /// yearly prices divided by 12. Trials and lifetime purchases are not recurring revenue.
    pub mrr_kopecks: i64,
    pub active_subscriptions: i64,
    pub lifetime_purchases: i64,
    pub new_users_30d: i64,
    /// Recurring subscriptions active 30 days ago that were canceled since, divided by those active 30 days ago.
    pub churn_30d: Option<f64>,
    pub churn_lost: i64,
    pub churn_base: i64,
    pub waitlist: i64,
}

pub async fn kpis(pool: &PgPool) -> sqlx::Result<Kpis> {
    let row = sqlx::query!(
        r#"SELECT
             (SELECT COALESCE(sum(CASE p.interval WHEN 'month' THEN p.price_kopecks WHEN 'year' THEN p.price_kopecks / 12 ELSE 0 END), 0)
                FROM subscriptions s JOIN plans p ON p.id = s.plan_id
                WHERE s.status IN ('active', 'past_due') AND p.interval IN ('month', 'year'))::bigint AS "mrr!",
             (SELECT count(*) FROM subscriptions s JOIN plans p ON p.id = s.plan_id
                WHERE s.status IN ('active', 'trialing') AND p.interval IN ('month', 'year')) AS "active!",
             (SELECT count(*) FROM subscriptions s JOIN plans p ON p.id = s.plan_id
                WHERE s.status = 'active' AND p.interval = 'once') AS "lifetime!",
             (SELECT count(*) FROM users WHERE created_at >= now() - interval '30 days') AS "new_users!",
             (SELECT count(*) FROM subscriptions s JOIN plans p ON p.id = s.plan_id
                WHERE p.interval IN ('month', 'year') AND s.status NOT IN ('incomplete', 'incomplete_expired')
                  AND s.created_at < now() - interval '30 days'
                  AND (s.canceled_at IS NULL OR s.canceled_at >= now() - interval '30 days')) AS "base!",
             (SELECT count(*) FROM subscriptions s JOIN plans p ON p.id = s.plan_id
                WHERE p.interval IN ('month', 'year') AND s.created_at < now() - interval '30 days'
                  AND s.canceled_at >= now() - interval '30 days') AS "lost!",
             (SELECT count(*) FROM waitlist) AS "waitlist!""#
    )
    .fetch_one(pool)
    .await?;
    Ok(Kpis {
        mrr_kopecks: row.mrr,
        active_subscriptions: row.active,
        lifetime_purchases: row.lifetime,
        new_users_30d: row.new_users,
        churn_30d: (row.base > 0).then(|| row.lost as f64 / row.base as f64),
        churn_lost: row.lost,
        churn_base: row.base,
        waitlist: row.waitlist,
    })
}

#[derive(Debug, Serialize)]
pub struct MrrPoint {
    pub month: String,
    pub mrr_kopecks: i64,
}

/// MRR at the end of each of the last 12 months (the current month: as of now),
/// reconstructed from subscription start and cancellation dates.
pub async fn mrr_series(pool: &PgPool) -> sqlx::Result<Vec<MrrPoint>> {
    sqlx::query_as!(
        MrrPoint,
        r#"WITH months AS (
               SELECT m, LEAST(m + interval '1 month', now()) AS at
               FROM generate_series(date_trunc('month', now()) - interval '11 months', date_trunc('month', now()), interval '1 month') AS m
           )
           SELECT to_char(m, 'YYYY-MM') AS "month!",
                  COALESCE((
                      SELECT sum(CASE p.interval WHEN 'month' THEN p.price_kopecks ELSE p.price_kopecks / 12 END)
                      FROM subscriptions s JOIN plans p ON p.id = s.plan_id
                      WHERE p.interval IN ('month', 'year')
                        AND s.status NOT IN ('incomplete', 'incomplete_expired', 'trialing')
                        AND s.created_at < months.at
                        AND (s.canceled_at IS NULL OR s.canceled_at >= months.at)
                  ), 0)::bigint AS "mrr_kopecks!"
           FROM months ORDER BY m"#
    )
    .fetch_all(pool)
    .await
}

#[derive(Debug, Serialize)]
pub struct WaitlistItem {
    pub email: String,
    pub source: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub async fn recent_waitlist(pool: &PgPool, limit: i64) -> sqlx::Result<Vec<WaitlistItem>> {
    sqlx::query_as!(WaitlistItem, "SELECT email, source, created_at FROM waitlist ORDER BY created_at DESC LIMIT $1", limit)
        .fetch_all(pool)
        .await
}
