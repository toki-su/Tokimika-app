//! Admin panel (SSR under /admin, JSON under /api/admin). Guarded by `require_admin`;
//! role changes additionally require OWNER.

use askama::Template;
use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Redirect, Response},
    Form, Json,
};
use time::OffsetDateTime;
use serde::Deserialize;
use serde_json::{json, Value};
use tower_sessions::Session;
use uuid::Uuid;
use validator::Validate;

use crate::{
    error::{AppError, AppResult},
    middleware::csrf,
    models::{
        content, format_rub, payment, plan, stats, subscription,
        user::{self, Role, User, UserFilter},
    },
    routes::pages::{date, render, status_class},
    services::{auth::AuthSession, stripe as stripe_svc},
    state::AppState,
};

const FLASH: &str = "admin_flash";

pub struct AdminNav {
    pub email: String,
    pub role: String,
    pub initials: String,
    pub active: &'static str,
    pub search: String,
    pub flash: Option<String>,
}

async fn admin_nav(user: &User, session: &Session, active: &'static str, search: &str) -> AppResult<AdminNav> {
    let flash = session.remove::<String>(FLASH).await.map_err(|e| AppError::Internal(e.into()))?;
    let initials = user.email.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    Ok(AdminNav { email: user.email.clone(), role: user.role.to_string(), initials, active, search: search.to_string(), flash })
}

async fn flash(session: &Session, message: impl Into<String>) -> AppResult<()> {
    session.insert(FLASH, message.into()).await.map_err(|e| AppError::Internal(e.into()))
}

fn current(auth: &AuthSession) -> AppResult<User> {
    auth.user.clone().ok_or(AppError::Unauthorized)
}

pub struct Pager {
    pub summary: String,
    pub prev: Option<String>,
    pub next: Option<String>,
}

#[derive(Debug, Deserialize, Default, Clone)]
pub struct ListQuery {
    q: Option<String>,
    role: Option<String>,
    status: Option<String>,
    plan: Option<String>,
    page: Option<i64>,
    limit: Option<i64>,
}

impl ListQuery {
    fn limit(&self) -> i64 {
        self.limit.unwrap_or(25).clamp(1, 100)
    }
    fn page(&self) -> i64 {
        self.page.unwrap_or(1).max(1)
    }
    fn offset(&self) -> i64 {
        (self.page() - 1) * self.limit()
    }
    fn opt(v: &Option<String>) -> Option<String> {
        v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
    }
    fn pager(&self, base: &str, total: i64) -> Pager {
        let page = self.page();
        let pages = ((total + self.limit() - 1) / self.limit()).max(1);
        let link = |p: i64| {
            let mut params: Vec<(String, String)> = vec![];
            for (k, v) in [("q", &self.q), ("role", &self.role), ("status", &self.status), ("plan", &self.plan)] {
                if let Some(v) = Self::opt(v) {
                    params.push((k.into(), v));
                }
            }
            params.push(("page".into(), p.to_string()));
            let query = params.iter().map(|(k, v)| format!("{k}={}", urlencode(v))).collect::<Vec<_>>().join("&");
            format!("{base}?{query}")
        };
        Pager {
            summary: format!("Страница {page} из {pages} · всего {total}"),
            prev: (page > 1).then(|| link(page - 1)),
            next: (page < pages).then(|| link(page + 1)),
        }
    }
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// --- Dashboard ----------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/dashboard.html")]
struct DashboardPage {
    admin: AdminNav,
    generated_at: String,
    mrr: String,
    active: i64,
    lifetime: i64,
    new_users: i64,
    waitlist: i64,
    churn: String,
    churn_note: String,
    mrr_svg: String,
    mrr_rows: Vec<(String, String)>,
    payments: Vec<PaymentRow>,
}

/// Bar chart as inline SVG (no external script; the CSP allows only 'self').
fn mrr_chart(points: &[stats::MrrPoint]) -> String {
    let (w, h, left, bottom, top) = (640.0_f64, 220.0_f64, 52.0_f64, 196.0_f64, 14.0_f64);
    let max = points.iter().map(|p| p.mrr_kopecks).max().unwrap_or(0).max(1) as f64;
    let step = (w - left - 8.0) / points.len().max(1) as f64;
    let mut svg = format!(r#"<svg viewBox="0 0 {w} {h}" role="img" aria-label="MRR по месяцам">"#);
    for i in 0..=2 {
        let v = max * i as f64 / 2.0;
        let y = bottom - (bottom - top) * i as f64 / 2.0;
        svg.push_str(&format!(r#"<line class="grid" x1="{left}" x2="{w}" y1="{y:.1}" y2="{y:.1}"/><text class="axis" x="{}" y="{:.1}" text-anchor="end">{}</text>"#, left - 6.0, y + 3.0, html_escape(&format_rub(v as i64 / 100 * 100))));
    }
    for (i, p) in points.iter().enumerate() {
        let bh = (bottom - top) * p.mrr_kopecks as f64 / max;
        let x = left + i as f64 * step + 3.0;
        let bw = (step - 6.0).max(2.0);
        let class = if i + 1 == points.len() { "bar now" } else { "bar" };
        let label = format!("{}: {}", p.month, format_rub(p.mrr_kopecks));
        svg.push_str(&format!(
            r#"<rect class="{class}" x="{x:.1}" y="{:.1}" width="{bw:.1}" height="{bh:.1}" rx="3"><title>{}</title></rect><text class="axis" x="{:.1}" y="{}" text-anchor="middle">{}</text>"#,
            bottom - bh,
            html_escape(&label),
            x + bw / 2.0,
            bottom + 16.0,
            &p.month[5..]
        ));
    }
    svg.push_str("</svg>");
    svg
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub async fn dashboard(State(state): State<AppState>, auth: AuthSession, session: Session) -> AppResult<Response> {
    let user = current(&auth)?;
    let k = stats::kpis(&state.pool).await?;
    let series = stats::mrr_series(&state.pool).await?;
    let (recent, _) = payment::list(&state.pool, None, None, 10, 0).await?;
    render(DashboardPage {
        admin: admin_nav(&user, &session, "dashboard", "").await?,
        generated_at: OffsetDateTime::now_utc().format(time::macros::format_description!("[day].[month].[year] [hour]:[minute] UTC")).unwrap_or_default(),
        mrr: format_rub(k.mrr_kopecks),
        active: k.active_subscriptions,
        lifetime: k.lifetime_purchases,
        new_users: k.new_users_30d,
        waitlist: k.waitlist,
        churn: k.churn_30d.map(|c| format!("{:.1}%", c * 100.0)).unwrap_or_else(|| "—".into()),
        churn_note: if k.churn_base > 0 {
            format!("{} из {} подписок, активных месяц назад", k.churn_lost, k.churn_base)
        } else {
            "месяц назад активных подписок не было".into()
        },
        mrr_svg: mrr_chart(&series),
        mrr_rows: series.iter().map(|p| (p.month.clone(), format_rub(p.mrr_kopecks))).collect(),
        payments: recent.into_iter().map(PaymentRow::from).collect(),
    })
}

pub async fn api_stats(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(Json(json!({ "kpis": stats::kpis(&state.pool).await?, "mrr": stats::mrr_series(&state.pool).await? })))
}

// --- Users -----------------------------------------------------------------------------

pub struct UserRow {
    pub id: Uuid,
    pub email: String,
    pub plan: String,
    pub sub_status: Option<String>,
    pub blocked: bool,
    pub created: String,
    pub role: String,
    pub is_self: bool,
    pub can_block: bool,
}

#[derive(Template)]
#[template(path = "admin/users.html")]
struct UsersPage {
    admin: AdminNav,
    csrf: String,
    users: Vec<UserRow>,
    total: i64,
    q: String,
    role: String,
    status: String,
    plan: String,
    plans: Vec<(String, String)>,
    roles: Vec<String>,
    can_change_roles: bool,
    pager: Pager,
}

fn user_filter(q: &ListQuery) -> UserFilter {
    UserFilter {
        q: ListQuery::opt(&q.q),
        role: ListQuery::opt(&q.role).filter(|r| r.parse::<Role>().is_ok()),
        status: ListQuery::opt(&q.status).filter(|s| s == "active" || s == "blocked"),
        plan: ListQuery::opt(&q.plan),
        limit: q.limit(),
        offset: q.offset(),
    }
}

pub async fn users(State(state): State<AppState>, auth: AuthSession, session: Session, Query(q): Query<ListQuery>) -> AppResult<Response> {
    let me = current(&auth)?;
    let (rows, total) = user::list(&state.pool, &user_filter(&q)).await?;
    let plans = plan::all(&state.pool).await?.into_iter().filter(|p| p.interval != "free").map(|p| (p.id, p.name)).collect();
    render(UsersPage {
        admin: admin_nav(&me, &session, "users", q.q.as_deref().unwrap_or("")).await?,
        csrf: csrf::token(&session).await?,
        users: rows
            .into_iter()
            .map(|u| {
                let entitled = u.subscription_status.as_deref().is_some_and(|s| matches!(s, "active" | "trialing" | "past_due"));
                let is_self = u.id == me.id;
                // Nobody blocks themselves; only an OWNER may block another OWNER.
                let can_block = !is_self && (u.role != "OWNER" || me.role == Role::Owner);
                UserRow {
                    id: u.id,
                    plan: if entitled { u.plan_name.clone().unwrap_or_else(|| "Free".into()) } else { "Free".into() },
                    sub_status: u.subscription_status.as_deref().map(|s| subscription::status_label(s).to_string()),
                    blocked: u.blocked_at.is_some(),
                    created: date(u.created_at),
                    email: u.email,
                    role: u.role,
                    is_self,
                    can_block,
                }
            })
            .collect(),
        total,
        q: q.q.clone().unwrap_or_default(),
        role: q.role.clone().unwrap_or_default(),
        status: q.status.clone().unwrap_or_default(),
        plan: q.plan.clone().unwrap_or_default(),
        plans,
        roles: Role::ALL.iter().map(|r| r.as_str().to_string()).collect(),
        can_change_roles: me.role == Role::Owner,
        pager: q.pager("/admin/users", total),
    })
}

pub async fn api_users(State(state): State<AppState>, Query(q): Query<ListQuery>) -> AppResult<Json<Value>> {
    let (rows, total) = user::list(&state.pool, &user_filter(&q)).await?;
    Ok(Json(json!({ "items": rows, "total": total, "limit": q.limit(), "offset": q.offset() })))
}

#[derive(Debug, Deserialize)]
pub struct RoleIn {
    role: String,
    #[serde(default)]
    csrf: String,
}

/// Changing roles is OWNER-only; an owner cannot change their own role,
/// and the last active OWNER cannot be demoted.
async fn change_role(state: &AppState, me: &User, target: Uuid, role: &str) -> AppResult<String> {
    if me.role != Role::Owner {
        return Err(AppError::Forbidden);
    }
    let role: Role = role.parse().map_err(|_| AppError::BadRequest("Неизвестная роль".into()))?;
    if target == me.id {
        return Err(AppError::BadRequest("Нельзя изменить собственную роль".into()));
    }
    let target_user = user::find_by_id(&state.pool, target).await?.ok_or(AppError::NotFound)?;
    if target_user.role == Role::Owner && role != Role::Owner && user::count_owners(&state.pool).await? <= 1 {
        return Err(AppError::Conflict("Нельзя понизить последнего владельца".into()));
    }
    user::set_role(&state.pool, target, role).await?;
    tracing::info!(admin = %me.id, target = %target, role = %role, "role changed");
    Ok(format!("{}: роль {}", target_user.email, role))
}

async fn change_block(state: &AppState, me: &User, target: Uuid, blocked: bool) -> AppResult<String> {
    if target == me.id {
        return Err(AppError::BadRequest("Нельзя заблокировать себя".into()));
    }
    let target_user = user::find_by_id(&state.pool, target).await?.ok_or(AppError::NotFound)?;
    if target_user.role == Role::Owner && me.role != Role::Owner {
        return Err(AppError::Forbidden);
    }
    user::set_blocked(&state.pool, target, blocked).await?;
    tracing::info!(admin = %me.id, target = %target, blocked, "block changed");
    Ok(format!("{}: {}", target_user.email, if blocked { "заблокирован" } else { "разблокирован" }))
}

pub async fn role_form(State(state): State<AppState>, auth: AuthSession, session: Session, Path(id): Path<Uuid>, Form(f): Form<RoleIn>) -> AppResult<Redirect> {
    csrf::verify(&session, &f.csrf).await?;
    let me = current(&auth)?;
    let message = change_role(&state, &me, id, &f.role).await?;
    flash(&session, message).await?;
    Ok(Redirect::to("/admin/users"))
}

pub async fn role_api(State(state): State<AppState>, auth: AuthSession, Path(id): Path<Uuid>, Json(f): Json<RoleIn>) -> AppResult<Json<Value>> {
    let me = current(&auth)?;
    Ok(Json(json!({ "ok": true, "message": change_role(&state, &me, id, &f.role).await? })))
}

#[derive(Debug, Deserialize)]
pub struct BlockIn {
    blocked: bool,
    #[serde(default)]
    csrf: String,
}

pub async fn block_form(State(state): State<AppState>, auth: AuthSession, session: Session, Path(id): Path<Uuid>, Form(f): Form<BlockIn>) -> AppResult<Redirect> {
    csrf::verify(&session, &f.csrf).await?;
    let me = current(&auth)?;
    let message = change_block(&state, &me, id, f.blocked).await?;
    flash(&session, message).await?;
    Ok(Redirect::to("/admin/users"))
}

pub async fn block_api(State(state): State<AppState>, auth: AuthSession, Path(id): Path<Uuid>, Json(f): Json<BlockIn>) -> AppResult<Json<Value>> {
    let me = current(&auth)?;
    Ok(Json(json!({ "ok": true, "message": change_block(&state, &me, id, f.blocked).await? })))
}

// --- Subscriptions ---------------------------------------------------------------------------

pub struct SubRow {
    pub email: String,
    pub plan: String,
    pub status: String,
    pub class: &'static str,
    pub cancel_at_period_end: bool,
    pub period_end: String,
    pub created: String,
    pub stripe_id: String,
}

#[derive(Template)]
#[template(path = "admin/subscriptions.html")]
struct SubscriptionsPage {
    admin: AdminNav,
    csrf: String,
    rows: Vec<SubRow>,
    total: i64,
    status: String,
    statuses: Vec<(&'static str, &'static str)>,
    stripe_ready: bool,
    pager: Pager,
}

fn valid_sub_status(q: &ListQuery) -> Option<String> {
    ListQuery::opt(&q.status).filter(|s| subscription::STATUSES.contains(&s.as_str()))
}

pub async fn subscriptions(State(state): State<AppState>, auth: AuthSession, session: Session, Query(q): Query<ListQuery>) -> AppResult<Response> {
    let me = current(&auth)?;
    let (rows, total) = subscription::list(&state.pool, valid_sub_status(&q).as_deref(), q.limit(), q.offset()).await?;
    render(SubscriptionsPage {
        admin: admin_nav(&me, &session, "subscriptions", "").await?,
        csrf: csrf::token(&session).await?,
        rows: rows
            .into_iter()
            .map(|s| SubRow {
                email: s.email,
                plan: s.plan_name,
                class: status_class(&s.status),
                status: subscription::status_label(&s.status).into(),
                cancel_at_period_end: s.cancel_at_period_end,
                period_end: s.current_period_end.map(date).unwrap_or_else(|| "—".into()),
                created: date(s.created_at),
                stripe_id: s.stripe_subscription_id.unwrap_or_default(),
            })
            .collect(),
        total,
        status: q.status.clone().unwrap_or_default(),
        statuses: subscription::STATUSES.iter().map(|s| (*s, subscription::status_label(s))).collect(),
        stripe_ready: state.stripe.is_some(),
        pager: q.pager("/admin/subscriptions", total),
    })
}

pub async fn api_subscriptions(State(state): State<AppState>, Query(q): Query<ListQuery>) -> AppResult<Json<Value>> {
    let (rows, total) = subscription::list(&state.pool, valid_sub_status(&q).as_deref(), q.limit(), q.offset()).await?;
    Ok(Json(json!({ "items": rows, "total": total, "limit": q.limit(), "offset": q.offset() })))
}

#[derive(Debug, Deserialize)]
pub struct CsrfOnly {
    #[serde(default)]
    csrf: String,
}

pub async fn sync_form(State(state): State<AppState>, session: Session, Form(f): Form<CsrfOnly>) -> AppResult<Redirect> {
    csrf::verify(&session, &f.csrf).await?;
    let r = stripe_svc::sync_subscriptions(&state).await?;
    flash(&session, format!("Синхронизация: проверено {}, обновлено {}, ошибок {}", r.checked, r.updated, r.failed)).await?;
    Ok(Redirect::to("/admin/subscriptions"))
}

pub async fn sync_api(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(Json(json!(stripe_svc::sync_subscriptions(&state).await?)))
}

// --- Payments ---------------------------------------------------------------------------------

pub struct PaymentRow {
    pub date: String,
    pub email: String,
    pub plan: String,
    pub amount: String,
    pub status: String,
    pub class: &'static str,
    pub stripe_id: String,
}

impl From<payment::PaymentListItem> for PaymentRow {
    fn from(p: payment::PaymentListItem) -> Self {
        PaymentRow {
            date: date(p.paid_at.unwrap_or(p.created_at)),
            email: p.email,
            plan: p.plan_name.unwrap_or_else(|| "—".into()),
            amount: format_rub(p.amount_kopecks),
            class: status_class(&p.status),
            status: payment::status_label(&p.status).into(),
            stripe_id: p.stripe_invoice_id.unwrap_or_default(),
        }
    }
}

#[derive(Template)]
#[template(path = "admin/payments.html")]
struct PaymentsPage {
    admin: AdminNav,
    rows: Vec<PaymentRow>,
    total: i64,
    status: String,
    statuses: Vec<(&'static str, &'static str)>,
    csv_query: String,
    pager: Pager,
}

const PAYMENT_STATUSES: [&str; 4] = ["paid", "failed", "refunded", "open"];

fn valid_payment_status(q: &ListQuery) -> Option<String> {
    ListQuery::opt(&q.status).filter(|s| PAYMENT_STATUSES.contains(&s.as_str()))
}

pub async fn payments(State(state): State<AppState>, auth: AuthSession, session: Session, Query(q): Query<ListQuery>) -> AppResult<Response> {
    let me = current(&auth)?;
    let status = valid_payment_status(&q);
    let (rows, total) = payment::list(&state.pool, status.as_deref(), None, q.limit(), q.offset()).await?;
    render(PaymentsPage {
        admin: admin_nav(&me, &session, "payments", "").await?,
        rows: rows.into_iter().map(PaymentRow::from).collect(),
        total,
        csv_query: status.as_deref().map(|s| format!("?status={s}")).unwrap_or_default(),
        status: status.unwrap_or_default(),
        statuses: PAYMENT_STATUSES.iter().map(|s| (*s, payment::status_label(s))).collect(),
        pager: q.pager("/admin/payments", total),
    })
}

pub async fn api_payments(State(state): State<AppState>, Query(q): Query<ListQuery>) -> AppResult<Json<Value>> {
    let (rows, total) = payment::list(&state.pool, valid_payment_status(&q).as_deref(), None, q.limit(), q.offset()).await?;
    Ok(Json(json!({ "items": rows, "total": total, "limit": q.limit(), "offset": q.offset() })))
}

/// CSV of all payments matching the filter (no pagination).
pub async fn payments_csv(State(state): State<AppState>, Query(q): Query<ListQuery>) -> AppResult<Response> {
    let (rows, _) = payment::list(&state.pool, valid_payment_status(&q).as_deref(), None, i64::MAX, 0).await?;
    let filename = format!("tomika-payments-{}.csv", OffsetDateTime::now_utc().format(time::macros::format_description!("[year]-[month]-[day]")).unwrap_or_default());
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\"")),
        ],
        // BOM so that Excel opens UTF-8 (Cyrillic) correctly.
        format!("\u{feff}{}", payment::to_csv(&rows)),
    )
        .into_response())
}

// --- Content --------------------------------------------------------------------------------------

pub struct ContentRow {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub published: bool,
    pub created: String,
    pub author: Option<String>,
}

#[derive(Template)]
#[template(path = "admin/content.html")]
struct ContentPage {
    admin: AdminNav,
    csrf: String,
    items: Vec<ContentRow>,
    error: Option<String>,
}

async fn content_page(state: &AppState, me: &User, session: &Session, error: Option<String>) -> AppResult<Response> {
    let items = content::list(&state.pool, false).await?;
    render(ContentPage {
        admin: admin_nav(me, session, "content", "").await?,
        csrf: csrf::token(session).await?,
        items: items
            .into_iter()
            .map(|c| ContentRow { id: c.id, slug: c.slug, title: c.title, published: c.published, created: date(c.created_at), author: c.author_email })
            .collect(),
        error,
    })
}

pub async fn content_index(State(state): State<AppState>, auth: AuthSession, session: Session) -> AppResult<Response> {
    let me = current(&auth)?;
    content_page(&state, &me, &session, None).await
}

#[derive(Debug, Deserialize, Validate)]
pub struct ContentIn {
    #[validate(length(min = 1, max = 200))]
    title: String,
    #[validate(length(min = 1, max = 80))]
    slug: String,
    #[validate(length(max = 20000))]
    #[serde(default)]
    body: String,
    #[serde(default)]
    csrf: String,
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

pub async fn content_create(State(state): State<AppState>, auth: AuthSession, session: Session, Form(f): Form<ContentIn>) -> AppResult<Response> {
    csrf::verify(&session, &f.csrf).await?;
    let me = current(&auth)?;
    let slug = f.slug.trim().to_lowercase();
    if f.validate().is_err() || !valid_slug(&slug) {
        return content_page(&state, &me, &session, Some("Заполните заголовок; адрес — латиница, цифры и дефисы.".into())).await;
    }
    match content::create(&state.pool, &slug, f.title.trim(), &f.body, me.id).await? {
        Some(_) => {
            flash(&session, format!("Черновик «{}» сохранён", f.title.trim())).await?;
            Ok(Redirect::to("/admin/content").into_response())
        }
        None => content_page(&state, &me, &session, Some("Такой адрес уже занят.".into())).await,
    }
}

#[derive(Debug, Deserialize)]
pub struct PublishIn {
    published: bool,
    #[serde(default)]
    csrf: String,
}

pub async fn content_publish(State(state): State<AppState>, session: Session, Path(id): Path<Uuid>, Form(f): Form<PublishIn>) -> AppResult<Redirect> {
    csrf::verify(&session, &f.csrf).await?;
    if !content::set_published(&state.pool, id, f.published).await? {
        return Err(AppError::NotFound);
    }
    flash(&session, if f.published { "Опубликовано" } else { "Снято с публикации" }).await?;
    Ok(Redirect::to("/admin/content"))
}

/// Public JSON: published entries.
pub async fn public_content(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let items = content::list(&state.pool, true).await?;
    Ok(Json(json!({ "items": items.iter().map(|c| json!({ "slug": c.slug, "title": c.title, "created_at": c.created_at })).collect::<Vec<_>>() })))
}

pub async fn public_content_item(State(state): State<AppState>, Path(slug): Path<String>) -> AppResult<Json<Value>> {
    let c = content::by_slug(&state.pool, &slug).await?.ok_or(AppError::NotFound)?;
    Ok(Json(json!({ "slug": c.slug, "title": c.title, "body": c.body, "created_at": c.created_at })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_rules() {
        assert!(valid_slug("first-post-2"));
        assert!(!valid_slug("First"));
        assert!(!valid_slug("a--b"));
        assert!(!valid_slug("-a"));
        assert!(!valid_slug(""));
    }

    #[test]
    fn chart_escapes_and_marks_current_month() {
        let svg = mrr_chart(&[
            stats::MrrPoint { month: "2026-01".into(), mrr_kopecks: 0 },
            stats::MrrPoint { month: "2026-02".into(), mrr_kopecks: 49000 },
        ]);
        assert!(svg.contains("bar now"));
        assert!(svg.contains("2026-02: 490 ₽"));
    }
}
