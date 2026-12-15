use time::OffsetDateTime;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct Content {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub body: String,
    pub published: bool,
    pub author_email: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub async fn list(pool: &PgPool, only_published: bool) -> sqlx::Result<Vec<Content>> {
    sqlx::query_as!(
        Content,
        r#"SELECT c.id, c.slug, c.title, c.body, c.published, u.email AS "author_email?", c.created_at
           FROM content c LEFT JOIN users u ON u.id = c.author_id
           WHERE (NOT $1 OR c.published) ORDER BY c.created_at DESC"#,
        only_published
    )
    .fetch_all(pool)
    .await
}

pub async fn by_slug(pool: &PgPool, slug: &str) -> sqlx::Result<Option<Content>> {
    sqlx::query_as!(
        Content,
        r#"SELECT c.id, c.slug, c.title, c.body, c.published, u.email AS "author_email?", c.created_at
           FROM content c LEFT JOIN users u ON u.id = c.author_id WHERE c.slug = $1 AND c.published"#,
        slug
    )
    .fetch_optional(pool)
    .await
}

/// `None` when the slug is taken.
pub async fn create(pool: &PgPool, slug: &str, title: &str, body: &str, author: Uuid) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar!(
        "INSERT INTO content (id, slug, title, body, author_id) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (slug) DO NOTHING RETURNING id",
        Uuid::new_v4(),
        slug,
        title,
        body,
        author
    )
    .fetch_optional(pool)
    .await
}

pub async fn set_published(pool: &PgPool, id: Uuid, published: bool) -> sqlx::Result<bool> {
    Ok(sqlx::query!("UPDATE content SET published = $2 WHERE id = $1", id, published).execute(pool).await?.rows_affected() == 1)
}
