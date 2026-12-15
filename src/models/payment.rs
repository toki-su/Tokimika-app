use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

pub struct NewPayment<'a> {
    pub user_id: Uuid,
    pub plan_id: Option<&'a str>,
    pub amount_kopecks: i64,
    pub currency: &'a str,
    pub status: &'a str,
    /// Stripe invoice id (`in_…`), or the Checkout Session id for one-time payments without an invoice.
    pub stripe_id: &'a str,
    pub paid_at: Option<OffsetDateTime>,
}

/// Idempotent by Stripe id: a later `invoice.paid` turns a `failed` row into `paid`.
pub async fn upsert(pool: &PgPool, p: &NewPayment<'_>) -> sqlx::Result<()> {
    sqlx::query!(
        r#"INSERT INTO payments (id, user_id, plan_id, amount_kopecks, currency, status, stripe_invoice_id, paid_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (stripe_invoice_id) DO UPDATE SET
               status = CASE WHEN payments.status = 'paid' THEN 'paid' ELSE EXCLUDED.status END,
               amount_kopecks = EXCLUDED.amount_kopecks,
               plan_id = COALESCE(EXCLUDED.plan_id, payments.plan_id),
               paid_at = COALESCE(payments.paid_at, EXCLUDED.paid_at)"#,
        Uuid::new_v4(),
        p.user_id,
        p.plan_id,
        p.amount_kopecks,
        p.currency.to_lowercase(),
        p.status,
        p.stripe_id,
        p.paid_at
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct PaymentListItem {
    pub id: Uuid,
    pub email: String,
    pub plan_name: Option<String>,
    pub amount_kopecks: i64,
    pub currency: String,
    pub status: String,
    pub stripe_invoice_id: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub paid_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub async fn list(pool: &PgPool, status: Option<&str>, user_id: Option<Uuid>, limit: i64, offset: i64) -> sqlx::Result<(Vec<PaymentListItem>, i64)> {
    let rows = sqlx::query_as!(
        PaymentListItem,
        r#"SELECT pm.id, u.email, p.name AS "plan_name?", pm.amount_kopecks, pm.currency, pm.status,
                  pm.stripe_invoice_id, pm.paid_at, pm.created_at
           FROM payments pm JOIN users u ON u.id = pm.user_id LEFT JOIN plans p ON p.id = pm.plan_id
           WHERE ($1::text IS NULL OR pm.status = $1) AND ($2::uuid IS NULL OR pm.user_id = $2)
           ORDER BY COALESCE(pm.paid_at, pm.created_at) DESC LIMIT $3 OFFSET $4"#,
        status,
        user_id,
        limit,
        offset
    )
    .fetch_all(pool)
    .await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM payments WHERE ($1::text IS NULL OR status = $1) AND ($2::uuid IS NULL OR user_id = $2)"#,
        status,
        user_id
    )
    .fetch_one(pool)
    .await?;
    Ok((rows, total))
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "paid" => "оплачен",
        "failed" => "ошибка оплаты",
        "refunded" => "возврат",
        "open" => "ожидает оплаты",
        _ => "неизвестно",
    }
}

/// RFC 4180 CSV: fields with commas, quotes or newlines are quoted, quotes doubled.
/// Cells starting with `=`, `+`, `-`, `@` are prefixed with `'` so spreadsheets do not run them as formulas.
pub fn to_csv(rows: &[PaymentListItem]) -> String {
    fn cell(value: &str) -> String {
        let value = if value.starts_with(['=', '+', '-', '@']) { format!("'{value}") } else { value.to_string() };
        if value.contains([',', '"', '\n', '\r']) { format!("\"{}\"", value.replace('"', "\"\"")) } else { value }
    }
    let mut out = String::from("id,email,plan,amount,currency,status,stripe_invoice_id,paid_at,created_at\r\n");
    for r in rows {
        let line = [
            r.id.to_string(),
            r.email.clone(),
            r.plan_name.clone().unwrap_or_default(),
            super::format_kopecks(r.amount_kopecks),
            r.currency.clone(),
            r.status.clone(),
            r.stripe_invoice_id.clone().unwrap_or_default(),
            r.paid_at.and_then(|t| t.format(&Rfc3339).ok()).unwrap_or_default(),
            r.created_at.format(&Rfc3339).unwrap_or_default(),
        ]
        .iter()
        .map(|v| cell(v))
        .collect::<Vec<_>>()
        .join(",");
        out.push_str(&line);
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_escapes_and_neutralises_formulas() {
        let row = PaymentListItem {
            id: Uuid::nil(),
            email: "=HYPERLINK(\"x\")@a.ru".into(),
            plan_name: Some("Pro, год".into()),
            amount_kopecks: 390000,
            currency: "rub".into(),
            status: "paid".into(),
            stripe_invoice_id: None,
            paid_at: None,
            created_at: OffsetDateTime::UNIX_EPOCH,
        };
        let csv = to_csv(&[row]);
        assert!(csv.contains("\"'=HYPERLINK(\"\"x\"\")@a.ru\""));
        assert!(csv.contains("\"Pro, год\""));
        assert!(csv.contains(",3900.00,rub,paid,"));
    }
}
