//! Seed data: OWNER user, plans, 20 demo users, demo subscriptions and 50 payments.
//!
//! Usage: `cargo run --bin seed` (reads DATABASE_URL; optional SEED_OWNER_EMAIL,
//! SEED_OWNER_PASSWORD, STRIPE_PRICE_PRO_MONTHLY, STRIPE_PRICE_PRO_YEARLY, STRIPE_PRICE_LIFETIME).
//! Re-running is safe: plans are upserted and demo rows are recreated.

use rand::{rngs::StdRng, Rng, SeedableRng};
use serde_json::json;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use tomika_backend::{
    models::{
        plan::{self, Feature, Plan},
        user::{self, Role},
    },
    services::auth::hash_password,
};
use uuid::Uuid;

const DEMO_DOMAIN: &str = "demo.tomika.invalid";

fn feature(key: &str, label: &str, value: serde_json::Value, soon: bool) -> Feature {
    Feature { key: key.into(), label: label.into(), value, soon }
}

/// Comparison table rows. Everything the extension does today is free; paid plans add support
/// and cloud features that are marked `soon` until they ship.
fn features(tier: &str) -> Vec<Feature> {
    let paid = tier != "free";
    vec![
        feature("hover", "Перевод и разбор при наведении", json!(true), false),
        feature("sites", "YouTube, Netflix и любые сайты", json!(true), false),
        feature("dictionary", "Словарь 11 690 слов, уровни 1–6", json!(true), false),
        feature("morphology", "Разбор частиц, окончаний и конструкций", json!(true), false),
        feature("highlight", "Подсветка незнакомых слов", json!(true), false),
        feature("cards", "Карточки с предложением и моментом видео", json!("без лимита"), false),
        feature("fsrs", "Повторения по FSRS-6", json!(true), false),
        feature("stats", "Статистика и календарь занятий", json!(true), false),
        feature("anki", "Экспорт и импорт Anki", json!(true), false),
        feature("backup", "Резервная копия в файл", json!(true), false),
        feature("papago", "Перевод предложений Papago (свой ключ)", json!(true), false),
        feature("sync", "Синхронизация между устройствами", json!(paid), true),
        feature("cloud", "Облачная резервная копия", json!(paid), true),
        feature("support", "Ответ поддержки в приоритете", json!(paid), false),
    ]
}

fn plans() -> Vec<Plan> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    vec![
        Plan { id: "free".into(), name: "Free".into(), price_kopecks: 0, interval: "free".into(), stripe_price_id: None, features: features("free"), sort_order: 0 },
        Plan { id: "pro_monthly".into(), name: "Pro (месяц)".into(), price_kopecks: 49_000, interval: "month".into(), stripe_price_id: env("STRIPE_PRICE_PRO_MONTHLY"), features: features("pro"), sort_order: 1 },
        Plan { id: "pro_yearly".into(), name: "Pro (год)".into(), price_kopecks: 390_000, interval: "year".into(), stripe_price_id: env("STRIPE_PRICE_PRO_YEARLY"), features: features("pro"), sort_order: 2 },
        Plan { id: "lifetime".into(), name: "Lifetime".into(), price_kopecks: 790_000, interval: "once".into(), stripe_price_id: env("STRIPE_PRICE_LIFETIME"), features: features("lifetime"), sort_order: 3 },
    ]
}

async fn seed(pool: &PgPool) -> anyhow::Result<()> {
    for p in plans() {
        plan::upsert(pool, &p).await?;
    }
    println!("plans: free, pro_monthly, pro_yearly, lifetime");

    let owner_email = std::env::var("SEED_OWNER_EMAIL").unwrap_or_else(|_| "owner@tomika.local".into());
    match user::find_by_email(pool, &owner_email).await? {
        Some(u) => println!("owner exists: {} ({})", u.email, u.role),
        None => {
            let (password, generated) = match std::env::var("SEED_OWNER_PASSWORD").ok().filter(|p| p.len() >= 8) {
                Some(p) => (p, false),
                None => {
                    let mut rng = rand::thread_rng();
                    ((0..20).map(|_| rng.sample(rand::distributions::Alphanumeric) as char).collect::<String>(), true)
                }
            };
            user::insert(pool, &owner_email, &hash_password(&password)?, Role::Owner).await?;
            if generated {
                println!("owner created: {owner_email} / {password}   (shown once — change it or set SEED_OWNER_PASSWORD)");
            } else {
                println!("owner created: {owner_email} (password from SEED_OWNER_PASSWORD)");
            }
        }
    }

    // Demo data is deterministic and lives on a reserved domain, so it is easy to remove.
    sqlx::query!("DELETE FROM users WHERE email LIKE '%@' || $1", DEMO_DOMAIN).execute(pool).await?;
    let mut rng = StdRng::seed_from_u64(20261206);
    let now = OffsetDateTime::now_utc();
    // One unusable hash for all demo accounts: nobody can log in as them.
    let locked_hash = hash_password(&Uuid::new_v4().to_string())?;
    let mut paying: Vec<(Uuid, &str, i64, OffsetDateTime, Option<OffsetDateTime>)> = vec![];
    for i in 1..=20 {
        let id = Uuid::new_v4();
        let created = now - Duration::days(rng.gen_range(3..360));
        let role = if i == 1 { "ADMIN" } else { "MEMBER" };
        sqlx::query!(
            "INSERT INTO users (id, email, password_hash, role, created_at, blocked_at) VALUES ($1, $2, $3, $4, $5, $6)",
            id,
            format!("demo{i:02}@{DEMO_DOMAIN}"),
            locked_hash,
            role,
            created,
            (i == 20).then_some(now - Duration::days(2))
        )
        .execute(pool)
        .await?;
        // Plans: 8 monthly, 4 yearly, 2 lifetime, the rest free.
        let (plan_id, price) = match i {
            2..=9 => ("pro_monthly", 49_000),
            10..=13 => ("pro_yearly", 390_000),
            14..=15 => ("lifetime", 790_000),
            _ => continue,
        };
        let status = match i {
            8 => "past_due",
            9 | 13 => "canceled",
            _ => "active",
        };
        let canceled_at = (status == "canceled").then(|| now - Duration::days(rng.gen_range(1..25)));
        let period_end = match plan_id {
            "pro_monthly" => Some(now + Duration::days(rng.gen_range(1..30))),
            "pro_yearly" => Some(now + Duration::days(rng.gen_range(30..330))),
            _ => None,
        };
        sqlx::query!(
            r#"INSERT INTO subscriptions (id, user_id, plan_id, status, current_period_end, stripe_subscription_id, created_at, canceled_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
            Uuid::new_v4(),
            id,
            plan_id,
            status,
            period_end,
            format!("{}_demo_{i:02}", if plan_id == "lifetime" { "cs" } else { "sub" }),
            created + Duration::days(1),
            canceled_at
        )
        .execute(pool)
        .await?;
        paying.push((id, plan_id, price, created + Duration::days(1), canceled_at));
    }

    // 50 payments: one per billing period from each subscription start (until cancellation or now),
    // newest first; a few renewals failed.
    let mut charges: Vec<(Uuid, &str, i64, OffsetDateTime)> = vec![];
    for &(user_id, plan_id, price, start, ended) in &paying {
        let step = match plan_id { "pro_monthly" => 30, "pro_yearly" => 365, _ => 0 };
        let mut at = start;
        loop {
            if at > ended.unwrap_or(now) { break; }
            charges.push((user_id, plan_id, price, at));
            if step == 0 { break; }
            at += Duration::days(step);
        }
    }
    charges.sort_by(|a, b| b.3.cmp(&a.3));
    charges.truncate(50);
    for (n, (user_id, plan_id, price, at)) in charges.iter().enumerate() {
        let status = if n % 13 == 4 { "failed" } else { "paid" };
        sqlx::query!(
            r#"INSERT INTO payments (id, user_id, plan_id, amount_kopecks, status, stripe_invoice_id, paid_at, created_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
            Uuid::new_v4(),
            user_id,
            *plan_id,
            price,
            status,
            format!("in_demo_{n:03}"),
            (status == "paid").then_some(*at),
            *at
        )
        .execute(pool)
        .await?;
    }
    println!("demo: 20 users, {} subscriptions, {} payments (domain {DEMO_DOMAIN})", paying.len(), charges.len());
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    let url = std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is not set"))?;
    let pool = PgPool::connect(&url).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    seed(&pool).await
}
