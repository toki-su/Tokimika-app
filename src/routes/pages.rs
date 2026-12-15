//! Server-rendered public pages: /pricing, /login, /register, /account (+ form posts).

use askama::Template;
use axum::{
    extract::{Query, State},
    response::{Html, IntoResponse, Redirect, Response},
    Form,
};
use serde::Deserialize;
use time::OffsetDateTime;
use tower_sessions::Session;
use validator::Validate;

use crate::{
    error::{AppError, AppResult},
    middleware::{auth::safe_next, csrf},
    models::{format_rub, payment, plan, subscription, user::User},
    services::auth::{AuthSession, Credentials},
    state::AppState,
};

pub struct Nav {
    pub user_email: Option<String>,
    pub is_admin: bool,
    pub active: &'static str,
}

impl Nav {
    fn new(user: Option<&User>, active: &'static str) -> Self {
        Self { user_email: user.map(|u| u.email.clone()), is_admin: user.is_some_and(|u| u.role.is_admin()), active }
    }
}

pub fn render(t: impl Template) -> AppResult<Response> {
    Ok(Html(t.render()?).into_response())
}

pub fn date(t: OffsetDateTime) -> String {
    t.format(time::macros::format_description!("[day].[month].[year]")).unwrap_or_default()
}

pub fn status_class(status: &str) -> &'static str {
    match status {
        "active" | "trialing" | "paid" => "ok",
        "past_due" | "incomplete" | "open" | "unpaid" | "paused" => "warn",
        "canceled" | "failed" | "incomplete_expired" | "refunded" => "danger",
        _ => "",
    }
}

// --- /pricing ---------------------------------------------------------------

/// One cell: `symbol` for the comparison table (✓, — or a short text such as «без лимита»),
/// `icon` + optional `note` for the plan cards.
pub struct Mark {
    pub symbol: String,
    pub icon: &'static str,
    pub note: String,
    pub yes: bool,
}

impl Mark {
    fn from(value: Option<&serde_json::Value>) -> Self {
        match value {
            Some(serde_json::Value::Bool(true)) => Self { symbol: "✓".into(), icon: "✓", note: String::new(), yes: true },
            Some(serde_json::Value::String(text)) => Self { symbol: text.clone(), icon: "✓", note: text.clone(), yes: true },
            _ => Self { symbol: "—".into(), icon: "—", note: String::new(), yes: false },
        }
    }
}

pub struct FeatureRow {
    pub label: String,
    pub soon: bool,
    pub free: Mark,
    pub pro: Mark,
    pub lifetime: Mark,
}

pub struct PlanView {
    pub name: String,
    pub price: String,
    pub note: String,
    pub price_id: String,
    pub mode: String,
    pub cta: String,
    pub buyable: bool,
    pub current: bool,
}

#[derive(Template)]
#[template(path = "pricing.html")]
struct PricingPage {
    nav: Nav,
    csrf: String,
    notice: Option<String>,
    free: PlanView,
    pro_month: Option<PlanView>,
    pro_year: Option<PlanView>,
    lifetime: Option<PlanView>,
    rows: Vec<FeatureRow>,
    yearly_saving: i64,
}

pub async fn pricing(State(state): State<AppState>, auth: AuthSession, session: Session) -> AppResult<Response> {
    let plans = plan::all(&state.pool).await?;
    let current_plan = match &auth.user {
        Some(u) => subscription::current_for_user(&state.pool, u.id)
            .await?
            .filter(|s| matches!(s.status.as_str(), "active" | "trialing" | "past_due"))
            .map(|s| s.plan_id),
        None => None,
    };
    let find = |interval: &str| plans.iter().find(|p| p.interval == interval);
    let view = |p: &plan::Plan, cta: &str, note: String| PlanView {
        name: p.name.clone(),
        price: format_rub(p.price_kopecks),
        note,
        price_id: p.stripe_price_id.clone().unwrap_or_default(),
        mode: p.checkout_mode().unwrap_or_default().to_string(),
        cta: cta.to_string(),
        buyable: state.config.stripe_enabled() && p.stripe_price_id.is_some(),
        current: current_plan.as_deref() == Some(p.id.as_str()),
    };
    let month = find("month");
    let year = find("year");
    let yearly_saving = match (month, year) {
        (Some(m), Some(y)) if m.price_kopecks > 0 => (100 - y.price_kopecks * 100 / (m.price_kopecks * 12)).max(0),
        _ => 0,
    };
    let year_note = year.map(|y| format!("≈ {} в месяц при оплате за год", format_rub(y.price_kopecks / 12))).unwrap_or_default();
    let free_plan = find("free");
    // Comparison rows come from the free plan's list; other plans are matched by key.
    fn value_of<'a>(p: Option<&'a plan::Plan>, key: &str) -> Option<&'a serde_json::Value> {
        p.and_then(|p| p.features.iter().find(|f| f.key == key)).map(|f| &f.value)
    }
    let rows = free_plan
        .or(month)
        .map(|base| {
            base.features
                .iter()
                .map(|f| FeatureRow {
                    label: f.label.clone(),
                    soon: f.soon,
                    free: Mark::from(value_of(free_plan, &f.key)),
                    pro: Mark::from(value_of(month.or(year), &f.key)),
                    lifetime: Mark::from(value_of(find("once"), &f.key)),
                })
                .collect()
        })
        .unwrap_or_default();
    let free = PlanView {
        name: free_plan.map(|p| p.name.clone()).unwrap_or_else(|| "Free".into()),
        price: format_rub(0),
        note: String::new(),
        price_id: String::new(),
        mode: String::new(),
        cta: String::new(),
        buyable: false,
        current: auth.user.is_some() && current_plan.is_none(),
    };
    let notice = (!state.config.stripe_enabled()).then(|| "Онлайн-оплата ещё не подключена. Бесплатный тариф доступен уже сейчас.".to_string());
    render(PricingPage {
        nav: Nav::new(auth.user.as_ref(), "pricing"),
        csrf: csrf::token(&session).await?,
        notice,
        free,
        pro_month: month.map(|p| view(p, "Оформить Pro", String::new())),
        pro_year: year.map(|p| view(p, "Оформить Pro на год", year_note)),
        lifetime: find("once").map(|p| view(p, "Купить навсегда", "Без продления и списаний".into())),
        rows,
        yearly_saving,
    })
}

// --- /login and /register -------------------------------------------------------

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    nav: Nav,
    csrf: String,
    register: bool,
    error: Option<String>,
    email: String,
    next: String,
    next_query: String,
}

#[derive(Deserialize)]
pub struct NextQuery {
    next: Option<String>,
}

async fn login_page(session: &Session, register: bool, next: String, email: String, error: Option<String>) -> AppResult<Response> {
    let next_query = if next == "/account" { String::new() } else { format!("?next={}", urlencode(&next)) };
    render(LoginPage { nav: Nav::new(None, ""), csrf: csrf::token(session).await?, register, error, email, next, next_query })
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub async fn login_form(auth: AuthSession, session: Session, Query(q): Query<NextQuery>) -> AppResult<Response> {
    let next = safe_next(q.next.as_deref());
    if auth.user.is_some() {
        return Ok(Redirect::to(&next).into_response());
    }
    login_page(&session, false, next, String::new(), None).await
}

pub async fn register_form(auth: AuthSession, session: Session, Query(q): Query<NextQuery>) -> AppResult<Response> {
    let next = safe_next(q.next.as_deref());
    if auth.user.is_some() {
        return Ok(Redirect::to(&next).into_response());
    }
    login_page(&session, true, next, String::new(), None).await
}

#[derive(Deserialize)]
pub struct AuthForm {
    email: String,
    password: String,
    #[serde(default)]
    csrf: String,
    next: Option<String>,
}

pub async fn login_submit(mut auth: AuthSession, session: Session, Form(f): Form<AuthForm>) -> AppResult<Response> {
    csrf::verify(&session, &f.csrf).await?;
    let next = safe_next(f.next.as_deref());
    let creds = Credentials { email: f.email.clone(), password: f.password };
    let user = auth.authenticate(creds).await.map_err(|e| AppError::Internal(anyhow::anyhow!("authenticate: {e}")))?;
    let Some(user) = user else {
        return login_page(&session, false, next, f.email, Some("Неверный email или пароль.".into())).await;
    };
    auth.login(&user).await.map_err(|e| AppError::Internal(anyhow::anyhow!("login: {e}")))?;
    Ok(Redirect::to(&next).into_response())
}

pub async fn register_submit(mut auth: AuthSession, session: Session, Form(f): Form<AuthForm>) -> AppResult<Response> {
    csrf::verify(&session, &f.csrf).await?;
    let next = safe_next(f.next.as_deref());
    let creds = Credentials { email: f.email.trim().to_string(), password: f.password };
    if let Err(errors) = creds.validate() {
        let message = if errors.field_errors().contains_key("email") { "Проверьте email." } else { "Пароль должен быть от 8 до 128 символов." };
        return login_page(&session, true, next, f.email, Some(message.into())).await;
    }
    let created = auth.backend.register(&creds).await.map_err(|e| AppError::Internal(e.into()))?;
    let Some(user) = created else {
        return login_page(&session, true, next, f.email, Some("Этот email уже зарегистрирован. Войдите в аккаунт.".into())).await;
    };
    auth.login(&user).await.map_err(|e| AppError::Internal(anyhow::anyhow!("login: {e}")))?;
    Ok(Redirect::to(&next).into_response())
}

#[derive(Deserialize)]
pub struct CsrfForm {
    #[serde(default)]
    csrf: String,
}

pub async fn logout_submit(mut auth: AuthSession, session: Session, Form(f): Form<CsrfForm>) -> AppResult<Redirect> {
    csrf::verify(&session, &f.csrf).await?;
    auth.logout().await.map_err(|e| AppError::Internal(anyhow::anyhow!("logout: {e}")))?;
    Ok(Redirect::to("/"))
}

// --- /account -------------------------------------------------------------------

pub struct PaymentView {
    pub date: String,
    pub plan: String,
    pub amount: String,
    pub status: String,
    pub class: &'static str,
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage {
    nav: Nav,
    csrf: String,
    email: String,
    role: String,
    checkout_success: bool,
    plan_name: String,
    status: Option<String>,
    status_class: &'static str,
    period_label: &'static str,
    period_end: Option<String>,
    member_since: String,
    can_manage: bool,
    payments: Vec<PaymentView>,
}

#[derive(Deserialize)]
pub struct AccountQuery {
    checkout: Option<String>,
}

pub async fn account(State(state): State<AppState>, auth: AuthSession, session: Session, Query(q): Query<AccountQuery>) -> AppResult<Response> {
    let user = auth.user.clone().ok_or(AppError::Unauthorized)?;
    let sub = subscription::current_for_user(&state.pool, user.id).await?;
    let entitled = sub.as_ref().is_some_and(|s| matches!(s.status.as_str(), "active" | "trialing" | "past_due"));
    let (payments, _) = payment::list(&state.pool, None, Some(user.id), 50, 0).await?;
    let period_label = match &sub {
        Some(s) if s.cancel_at_period_end => "Доступ до",
        Some(s) if s.status == "canceled" => "Закончилась",
        _ => "Следующее списание",
    };
    render(AccountPage {
        nav: Nav::new(Some(&user), "account"),
        csrf: csrf::token(&session).await?,
        email: user.email.clone(),
        role: user.role.to_string(),
        checkout_success: q.checkout.as_deref() == Some("success"),
        plan_name: match &sub {
            Some(s) if entitled => s.plan_name.clone(),
            _ => "Free".into(),
        },
        status: sub.as_ref().map(|s| subscription::status_label(&s.status).to_string()),
        status_class: sub.as_ref().map(|s| status_class(&s.status)).unwrap_or(""),
        period_label,
        period_end: sub.as_ref().filter(|s| s.plan_interval != "once").and_then(|s| s.current_period_end).map(date),
        member_since: date(user.created_at),
        can_manage: state.config.stripe_enabled() && user.stripe_customer_id.is_some(),
        payments: payments
            .into_iter()
            .map(|p| PaymentView {
                date: date(p.paid_at.unwrap_or(p.created_at)),
                plan: p.plan_name.unwrap_or_else(|| "—".into()),
                amount: format_rub(p.amount_kopecks),
                status: payment::status_label(&p.status).into(),
                class: status_class(&p.status),
            })
            .collect(),
    })
}
