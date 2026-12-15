use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// One row of the feature list / comparison table, stored in `plans.features` (JSONB).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Feature {
    pub key: String,
    pub label: String,
    /// `true` → ✓, `false` → —, a string → shown as text (e.g. "до 500").
    pub value: serde_json::Value,
    /// Feature announced but not shipped in the extension yet.
    #[serde(default)]
    pub soon: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub id: String,
    pub name: String,
    pub price_kopecks: i64,
    /// `free` | `month` | `year` | `once`
    pub interval: String,
    pub stripe_price_id: Option<String>,
    pub features: Vec<Feature>,
    pub sort_order: i32,
}

impl Plan {
    pub fn is_recurring(&self) -> bool {
        matches!(self.interval.as_str(), "month" | "year")
    }
    /// Monthly recurring revenue contributed by one active subscription, in kopecks.
    pub fn monthly_kopecks(&self) -> i64 {
        match self.interval.as_str() {
            "month" => self.price_kopecks,
            "year" => self.price_kopecks / 12,
            _ => 0,
        }
    }
    /// Stripe Checkout mode that matches the plan.
    pub fn checkout_mode(&self) -> Option<&'static str> {
        match self.interval.as_str() {
            "month" | "year" => Some("subscription"),
            "once" => Some("payment"),
            _ => None,
        }
    }
}

struct Row {
    id: String,
    name: String,
    price_kopecks: i64,
    interval: String,
    stripe_price_id: Option<String>,
    features: serde_json::Value,
    sort_order: i32,
}

impl From<Row> for Plan {
    fn from(r: Row) -> Self {
        Plan {
            id: r.id,
            name: r.name,
            price_kopecks: r.price_kopecks,
            interval: r.interval,
            stripe_price_id: r.stripe_price_id,
            features: serde_json::from_value(r.features).unwrap_or_default(),
            sort_order: r.sort_order,
        }
    }
}

pub async fn all(pool: &PgPool) -> sqlx::Result<Vec<Plan>> {
    let rows = sqlx::query_as!(
        Row,
        "SELECT id, name, price_kopecks, interval, stripe_price_id, features, sort_order FROM plans ORDER BY sort_order, id"
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Plan::from).collect())
}

pub async fn by_stripe_price(pool: &PgPool, price_id: &str) -> sqlx::Result<Option<Plan>> {
    let row = sqlx::query_as!(
        Row,
        "SELECT id, name, price_kopecks, interval, stripe_price_id, features, sort_order FROM plans WHERE stripe_price_id = $1",
        price_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Plan::from))
}

pub async fn by_id(pool: &PgPool, id: &str) -> sqlx::Result<Option<Plan>> {
    let row = sqlx::query_as!(
        Row,
        "SELECT id, name, price_kopecks, interval, stripe_price_id, features, sort_order FROM plans WHERE id = $1",
        id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Plan::from))
}

pub async fn upsert(pool: &PgPool, p: &Plan) -> sqlx::Result<()> {
    sqlx::query!(
        r#"INSERT INTO plans (id, name, price_kopecks, interval, stripe_price_id, features, sort_order)
           VALUES ($1, $2, $3, $4, $5, $6, $7)
           ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, price_kopecks = EXCLUDED.price_kopecks,
               interval = EXCLUDED.interval, stripe_price_id = COALESCE(EXCLUDED.stripe_price_id, plans.stripe_price_id),
               features = EXCLUDED.features, sort_order = EXCLUDED.sort_order"#,
        p.id,
        p.name,
        p.price_kopecks,
        p.interval,
        p.stripe_price_id,
        serde_json::to_value(&p.features).unwrap_or_default(),
        p.sort_order
    )
    .execute(pool)
    .await?;
    Ok(())
}
