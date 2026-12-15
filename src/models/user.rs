use std::{fmt, str::FromStr};

use time::OffsetDateTime;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Role {
    Member,
    Admin,
    Owner,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "OWNER",
            Self::Admin => "ADMIN",
            Self::Member => "MEMBER",
        }
    }
    pub fn is_admin(self) -> bool {
        self >= Self::Admin
    }
    pub const ALL: [Role; 3] = [Role::Owner, Role::Admin, Role::Member];
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "OWNER" => Ok(Self::Owner),
            "ADMIN" => Ok(Self::Admin),
            "MEMBER" => Ok(Self::Member),
            other => Err(format!("unknown role {other}")),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    #[serde(skip)]
    pub password_hash: String,
    pub role: Role,
    #[serde(skip)]
    pub stripe_customer_id: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub blocked_at: Option<OffsetDateTime>,
}

// Never print password hashes in logs.
impl fmt::Debug for User {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("User").field("id", &self.id).field("email", &self.email).field("role", &self.role).finish()
    }
}

struct Row {
    id: Uuid,
    email: String,
    password_hash: String,
    role: String,
    stripe_customer_id: Option<String>,
    created_at: OffsetDateTime,
    blocked_at: Option<OffsetDateTime>,
}

impl From<Row> for User {
    fn from(r: Row) -> Self {
        User {
            id: r.id,
            email: r.email,
            password_hash: r.password_hash,
            // The CHECK constraint guarantees one of the three values.
            role: r.role.parse().unwrap_or(Role::Member),
            stripe_customer_id: r.stripe_customer_id,
            created_at: r.created_at,
            blocked_at: r.blocked_at,
        }
    }
}

/// Emails are stored trimmed and lower-cased.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

pub async fn find_by_id(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<User>> {
    let row = sqlx::query_as!(
        Row,
        "SELECT id, email, password_hash, role, stripe_customer_id, created_at, blocked_at FROM users WHERE id = $1",
        id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(User::from))
}

pub async fn find_by_email(pool: &PgPool, email: &str) -> sqlx::Result<Option<User>> {
    let row = sqlx::query_as!(
        Row,
        "SELECT id, email, password_hash, role, stripe_customer_id, created_at, blocked_at FROM users WHERE email = $1",
        normalize_email(email)
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(User::from))
}

pub async fn find_by_customer(pool: &PgPool, customer_id: &str) -> sqlx::Result<Option<User>> {
    let row = sqlx::query_as!(
        Row,
        "SELECT id, email, password_hash, role, stripe_customer_id, created_at, blocked_at FROM users WHERE stripe_customer_id = $1",
        customer_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(User::from))
}

/// Inserts a user; returns `None` when the email is already taken.
pub async fn insert(pool: &PgPool, email: &str, password_hash: &str, role: Role) -> sqlx::Result<Option<User>> {
    let row = sqlx::query_as!(
        Row,
        r#"INSERT INTO users (id, email, password_hash, role) VALUES ($1, $2, $3, $4)
           ON CONFLICT (email) DO NOTHING
           RETURNING id, email, password_hash, role, stripe_customer_id, created_at, blocked_at"#,
        Uuid::new_v4(),
        normalize_email(email),
        password_hash,
        role.as_str()
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(User::from))
}

pub async fn set_stripe_customer(pool: &PgPool, id: Uuid, customer_id: &str) -> sqlx::Result<()> {
    sqlx::query!("UPDATE users SET stripe_customer_id = $2 WHERE id = $1", id, customer_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_role(pool: &PgPool, id: Uuid, role: Role) -> sqlx::Result<bool> {
    let done = sqlx::query!("UPDATE users SET role = $2 WHERE id = $1", id, role.as_str()).execute(pool).await?;
    Ok(done.rows_affected() == 1)
}

pub async fn set_blocked(pool: &PgPool, id: Uuid, blocked: bool) -> sqlx::Result<bool> {
    let done = sqlx::query!(
        "UPDATE users SET blocked_at = CASE WHEN $2 THEN COALESCE(blocked_at, now()) ELSE NULL END WHERE id = $1",
        id,
        blocked
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn count_owners(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM users WHERE role = 'OWNER' AND blocked_at IS NULL"#)
        .fetch_one(pool)
        .await
}

/// Row for the admin users table.
#[derive(Debug, Serialize)]
pub struct UserListItem {
    pub id: Uuid,
    pub email: String,
    pub role: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub blocked_at: Option<OffsetDateTime>,
    pub plan_name: Option<String>,
    pub subscription_status: Option<String>,
}

pub struct UserFilter {
    pub q: Option<String>,
    pub role: Option<String>,
    pub status: Option<String>,
    pub plan: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

/// Users with their latest subscription; filters are optional (NULL = no filter).
pub async fn list(pool: &PgPool, f: &UserFilter) -> sqlx::Result<(Vec<UserListItem>, i64)> {
    let q = f.q.as_deref().map(|s| format!("%{}%", s.trim().to_lowercase().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
    let rows = sqlx::query_as!(
        UserListItem,
        r#"SELECT u.id, u.email, u.role, u.created_at, u.blocked_at,
                  s.plan_name AS "plan_name?", s.status AS "subscription_status?"
           FROM users u
           LEFT JOIN LATERAL (
               SELECT p.name AS plan_name, s.status, s.plan_id
               FROM subscriptions s JOIN plans p ON p.id = s.plan_id
               WHERE s.user_id = u.id
               ORDER BY (s.status IN ('active', 'trialing', 'past_due')) DESC, s.created_at DESC
               LIMIT 1
           ) s ON true
           WHERE ($1::text IS NULL OR u.email LIKE $1)
             AND ($2::text IS NULL OR u.role = $2)
             AND ($3::text IS NULL OR ($3 = 'blocked' AND u.blocked_at IS NOT NULL) OR ($3 = 'active' AND u.blocked_at IS NULL))
             AND ($4::text IS NULL OR ($4 = 'free' AND (s.plan_id IS NULL OR s.status NOT IN ('active', 'trialing', 'past_due')))
                  OR (s.plan_id = $4 AND s.status IN ('active', 'trialing', 'past_due')))
           ORDER BY u.created_at DESC
           LIMIT $5 OFFSET $6"#,
        q,
        f.role,
        f.status,
        f.plan,
        f.limit,
        f.offset
    )
    .fetch_all(pool)
    .await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!"
           FROM users u
           LEFT JOIN LATERAL (
               SELECT s.status, s.plan_id FROM subscriptions s WHERE s.user_id = u.id
               ORDER BY (s.status IN ('active', 'trialing', 'past_due')) DESC, s.created_at DESC LIMIT 1
           ) s ON true
           WHERE ($1::text IS NULL OR u.email LIKE $1)
             AND ($2::text IS NULL OR u.role = $2)
             AND ($3::text IS NULL OR ($3 = 'blocked' AND u.blocked_at IS NOT NULL) OR ($3 = 'active' AND u.blocked_at IS NULL))
             AND ($4::text IS NULL OR ($4 = 'free' AND (s.plan_id IS NULL OR s.status NOT IN ('active', 'trialing', 'past_due')))
                  OR (s.plan_id = $4 AND s.status IN ('active', 'trialing', 'past_due')))"#,
        q,
        f.role,
        f.status,
        f.plan
    )
    .fetch_one(pool)
    .await?;
    Ok((rows, total))
}
