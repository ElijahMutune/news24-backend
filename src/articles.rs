use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use std::path::PathBuf;
use tokio::fs;
use uuid::Uuid;

use crate::auth::authenticate_user;

const MAX_ARTICLE_BODY_CHARS: usize = 500_000;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

#[derive(Clone)]
pub struct ArticleState {
    pub pool: PgPool,
    pub jwt_secret: String,
    pub uploads_dir: PathBuf,
}

pub fn author_router(state: ArticleState) -> Router {
    Router::new()
        .route("/", post(create_article))
        .route("/{id}", get(get_article_for_edit).put(update_article))
        .route("/{id}/revisions", get(list_article_revisions))
        .route(
            "/{id}/revisions/{revision_id}/restore",
            post(restore_article_revision),
        )
        .route("/{id}/image", post(upload_article_image))
        .route("/{id}/publish", post(publish_article))
        .layer(DefaultBodyLimit::max(MAX_IMAGE_BYTES + 128 * 1024))
        .with_state(state)
}

pub fn editor_router(state: ArticleState) -> Router {
    Router::new()
        .route("/articles", get(list_editor_articles))
        .with_state(state)
}

pub fn admin_router(state: ArticleState) -> Router {
    Router::new()
        .route("/", get(list_admin_articles))
        .route("/{id}/archive", patch(archive_article))
        .route("/{id}/revisions", get(list_article_revisions))
        .route(
            "/{id}/revisions/{revision_id}/restore",
            post(restore_article_revision),
        )
        .with_state(state)
}

pub fn public_router(state: ArticleState) -> Router {
    Router::new()
        .route("/articles", get(list_public_articles))
        .route("/articles/{slug}", get(get_public_article))
        .route("/categories", get(list_public_categories))
        .with_state(state)
}

#[derive(Deserialize)]
pub struct CreateArticleRequest {
    pub headline: String,
    pub summary: Option<String>,
    pub category: String,
    /// Store Tiptap-compatible JSON here. The frontend can send editor.getJSON().
    pub body: Value,
    #[serde(default)]
    pub is_breaking: bool,
}

#[derive(Deserialize)]
pub struct UpdateArticleRequest {
    pub headline: Option<String>,
    pub summary: Option<String>,
    pub category: Option<String>,
    pub body: Option<Value>,
    pub is_breaking: Option<bool>,
}

#[derive(Deserialize)]
pub struct PublicArticleQuery {
    pub q: Option<String>,
    pub category: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Serialize)]
struct ApiError {
    error: &'static str,
}

#[derive(FromRow)]
struct ArticleRow {
    id: Uuid,
    headline: String,
    slug: String,
    body: String,
    summary: Option<String>,
    category: String,
    featured_image_path: Option<String>,
    status: String,
    is_breaking: bool,
    author_id: Uuid,
    published_by: Option<Uuid>,
    published_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ArticleResponse {
    id: Uuid,
    headline: String,
    slug: String,
    body: Value,
    summary: Option<String>,
    category: String,
    featured_image_path: Option<String>,
    status: String,
    is_breaking: bool,
    author_id: Uuid,
    published_by: Option<Uuid>,
    published_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<ArticleRow> for ArticleResponse {
    fn from(row: ArticleRow) -> Self {
        let body = serde_json::from_str::<Value>(&row.body)
            .unwrap_or_else(|_| Value::String(row.body.clone()));
        Self {
            id: row.id,
            headline: row.headline,
            slug: row.slug,
            body,
            summary: row.summary,
            category: row.category,
            featured_image_path: row.featured_image_path,
            status: row.status,
            is_breaking: row.is_breaking,
            author_id: row.author_id,
            published_by: row.published_by,
            published_at: row.published_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(FromRow, Serialize)]
struct AdminArticleSummary {
    id: Uuid,
    headline: String,
    slug: String,
    category: String,
    status: String,
    is_breaking: bool,
    author_id: Uuid,
    author_username: String,
    author_name: String,
    published_by: Option<Uuid>,
    publisher_username: Option<String>,
    publisher_name: Option<String>,
    published_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize)]
struct ArticleRevisionRecord {
    id: Uuid,
    revision_number: i32,
    revision_data: Value,
    changed_by: Uuid,
    changed_at: DateTime<Utc>,
    changed_by_username: String,
    changed_by_name: String,
}
#[derive(FromRow, Serialize)]
struct EditorArticleSummary {
    id: Uuid,
    headline: String,
    slug: String,
    category: String,
    status: String,
    is_breaking: bool,
    featured_image_path: Option<String>,
    published_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct PublicArticleDetailRow {
    id: Uuid,
    headline: String,
    slug: String,
    body: String,
    summary: Option<String>,
    category: String,
    featured_image_path: Option<String>,
    status: String,
    is_breaking: bool,
    author_id: Uuid,
    published_by: Option<Uuid>,
    published_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    author_name: String,
    publisher_name: Option<String>,
}

#[derive(FromRow)]
struct PublicArticleRow {
    id: Uuid,
    headline: String,
    slug: String,
    summary: Option<String>,
    category: String,
    featured_image_path: Option<String>,
    is_breaking: bool,
    author_name: String,
    published_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct PublicArticleSummary {
    id: Uuid,
    headline: String,
    slug: String,
    summary: Option<String>,
    category: String,
    featured_image_path: Option<String>,
    is_breaking: bool,
    author_name: String,
    published_at: DateTime<Utc>,
}

impl From<PublicArticleRow> for PublicArticleSummary {
    fn from(row: PublicArticleRow) -> Self {
        Self {
            id: row.id,
            headline: row.headline,
            slug: row.slug,
            summary: row.summary,
            category: row.category,
            featured_image_path: row.featured_image_path,
            is_breaking: row.is_breaking,
            author_name: row.author_name,
            published_at: row.published_at,
        }
    }
}

async fn record_article_revision(
    tx: &mut Transaction<'_, Postgres>,
    article_id: Uuid,
    changed_by: Uuid,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    // The caller owns the transaction and already holds (or obtains here) the
    // article row lock. Snapshot and subsequent update therefore commit together.
    let row = sqlx::query_as::<_, ArticleRow>(
        r#"SELECT id, headline, slug, body, summary, category,
                  featured_image_path, status, is_breaking, author_id,
                  published_by, published_at, created_at, updated_at
           FROM articles WHERE id = $1 FOR UPDATE"#,
    )
    .bind(article_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "revision_read_failed"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "article_not_found"))?;

    let body = serde_json::from_str::<Value>(&row.body)
        .unwrap_or_else(|_| Value::String(row.body.clone()));
    let revision_data = serde_json::json!({
        "headline": row.headline,
        "slug": row.slug,
        "body": body,
        "summary": row.summary,
        "category": row.category,
        "featured_image_path": row.featured_image_path,
        "status": row.status,
        "is_breaking": row.is_breaking,
        "author_id": row.author_id,
        "published_by": row.published_by,
        "published_at": row.published_at,
        "created_at": row.created_at,
        "updated_at": row.updated_at
    });

    sqlx::query(
        r#"INSERT INTO article_revisions
           (article_id, revision_number, revision_data, changed_by)
           SELECT $1, COALESCE(MAX(revision_number), 0) + 1, $2, $3
           FROM article_revisions WHERE article_id = $1"#,
    )
    .bind(article_id)
    .bind(revision_data)
    .bind(changed_by)
    .execute(&mut **tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "revision_save_failed"))?;

    Ok(())
}

async fn log_article_action_tx(
    tx: &mut Transaction<'_, Postgres>,
    actor_id: Uuid,
    action: &'static str,
    article_id: Uuid,
    details: Value,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    sqlx::query(
        r#"INSERT INTO audit_logs (actor_id, action, entity_type, entity_id, details)
           VALUES ($1, $2, 'article', $3, $4)"#,
    )
    .bind(actor_id)
    .bind(action)
    .bind(article_id)
    .bind(details)
    .execute(&mut **tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_error"))?;
    Ok(())
}

async fn list_article_revisions(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Path(article_id): Path<Uuid>,
) -> Result<Json<Vec<ArticleRevisionRecord>>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let author_id = sqlx::query_scalar::<_, Uuid>("SELECT author_id FROM articles WHERE id = $1")
        .bind(article_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "article_not_found"))?;

    if role == "editor" && author_id != user_id {
        return Err(error(
            StatusCode::FORBIDDEN,
            "editors_can_only_view_their_own_article_revisions",
        ));
    }

    let revisions = sqlx::query_as::<_, ArticleRevisionRecord>(
        r#"SELECT r.id, r.revision_number, r.revision_data,
                  r.changed_by, r.changed_at,
                  u.username AS changed_by_username,
                  u.display_name AS changed_by_name
           FROM article_revisions r
           JOIN users u ON u.id = r.changed_by
           WHERE r.article_id = $1
           ORDER BY r.revision_number DESC"#,
    )
    .bind(article_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "revision_history_read_failed",
        )
    })?;

    Ok(Json(revisions))
}
async fn restore_article_revision(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Path((article_id, revision_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ArticleResponse>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    let current = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT author_id, status FROM articles WHERE id = $1 FOR UPDATE",
    )
    .bind(article_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "article_not_found"))?;

    if role == "editor" && (current.0 != user_id || current.1 != "draft") {
        return Err(error(
            StatusCode::FORBIDDEN,
            "editors_can_only_restore_their_own_drafts",
        ));
    }
    if current.1 == "archived" {
        return Err(error(
            StatusCode::CONFLICT,
            "archived_article_cannot_be_restored",
        ));
    }

    let snapshot = sqlx::query_scalar::<_, Value>(
        "SELECT revision_data FROM article_revisions WHERE id = $1 AND article_id = $2",
    )
    .bind(revision_id)
    .bind(article_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "revision_read_failed"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "revision_not_found"))?;

    let headline = snapshot
        .get("headline")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "revision_headline_missing",
            )
        })?;
    let category = snapshot
        .get("category")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "revision_category_missing",
            )
        })?;
    let body_value = snapshot
        .get("body")
        .ok_or_else(|| error(StatusCode::UNPROCESSABLE_ENTITY, "revision_body_missing"))?;
    let summary = snapshot
        .get("summary")
        .and_then(Value::as_str)
        .map(str::to_string);
    let featured_image_path = snapshot
        .get("featured_image_path")
        .and_then(Value::as_str)
        .map(str::to_string);
    let is_breaking = snapshot
        .get("is_breaking")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    validate_headline(headline)?;
    validate_body(body_value)?;
    let body = serde_json::to_string(body_value)
        .map_err(|_| error(StatusCode::UNPROCESSABLE_ENTITY, "revision_body_invalid"))?;
    let slug = make_slug(headline, article_id);

    record_article_revision(&mut tx, article_id, user_id).await?;

    let row = sqlx::query_as::<_, ArticleRow>(
        r#"UPDATE articles SET
             headline = $1, slug = $2, body = $3, summary = $4,
             category = $5, featured_image_path = $6, is_breaking = $7,
             updated_at = NOW()
           WHERE id = $8
           RETURNING id, headline, slug, body, summary, category, featured_image_path,
                     status, is_breaking, author_id, published_by, published_at,
                     created_at, updated_at"#,
    )
    .bind(headline)
    .bind(slug)
    .bind(body)
    .bind(summary)
    .bind(category)
    .bind(featured_image_path)
    .bind(is_breaking)
    .bind(article_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "revision_restore_failed"))?;

    log_article_action_tx(
        &mut tx,
        user_id,
        "article.revision_restored",
        article_id,
        serde_json::json!({ "revision_id": revision_id, "role": role }),
    )
    .await?;

    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;

    Ok(Json(row.into()))
}

async fn create_article(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Json(input): Json<CreateArticleRequest>,
) -> Result<(StatusCode, Json<ArticleResponse>), (StatusCode, Json<ApiError>)> {
    let (user_id, _role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let headline = input.headline.trim();
    let category = input.category.trim();
    validate_headline(headline)?;
    validate_category(&state.pool, category).await?;
    validate_body(&input.body)?;

    let summary = clean_optional_text(input.summary);
    if summary.as_ref().is_some_and(|s| s.chars().count() > 500) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "summary_too_long_max_500_characters",
        ));
    }

    let id = Uuid::new_v4();
    let slug = make_slug(headline, id);
    let body = serde_json::to_string(&input.body)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "body_is_not_valid_json"))?;

    let row = sqlx::query_as::<_, ArticleRow>(
        r#"INSERT INTO articles
           (id, headline, slug, body, summary, category, status, is_breaking, author_id)
           VALUES ($1, $2, $3, $4, $5, $6, 'draft', $7, $8)
           RETURNING id, headline, slug, body, summary, category, featured_image_path,
                     status, is_breaking, author_id, published_by, published_at, created_at, updated_at"#
    )
    .bind(id)
    .bind(headline)
    .bind(&slug)
    .bind(body)
    .bind(summary)
    .bind(category)
    .bind(input.is_breaking)
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "article_create_failed"))?;

    log_article_action(
        &state.pool,
        user_id,
        "article.created",
        id,
        serde_json::json!({"headline": headline}),
    )
    .await?;

    Ok((StatusCode::CREATED, Json(row.into())))
}

async fn get_article_for_edit(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Path(article_id): Path<Uuid>,
) -> Result<Json<ArticleResponse>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let row = sqlx::query_as::<_, ArticleRow>(
        r#"SELECT
            id, headline, slug, body, summary, category,
            featured_image_path, status, is_breaking,
            author_id, published_by, published_at,
            created_at, updated_at
        FROM articles
        WHERE id = $1
          AND ($2 = 'main_admin' OR author_id = $3)"#,
    )
    .bind(article_id)
    .bind(&role)
    .bind(user_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "article_not_found"))?;

    Ok(Json(row.into()))
}

async fn update_article(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Path(article_id): Path<Uuid>,
    Json(input): Json<UpdateArticleRequest>,
) -> Result<Json<ArticleResponse>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;
    let existing = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT author_id, status FROM articles WHERE id = $1 FOR UPDATE",
    )
    .bind(article_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "article_not_found"))?;

    let (author_id, status) = existing;
    if role == "editor" && (author_id != user_id || status != "draft") {
        return Err(error(
            StatusCode::FORBIDDEN,
            "editors_can_only_edit_their_own_drafts",
        ));
    }
    if role == "main_admin" && status == "archived" {
        return Err(error(
            StatusCode::CONFLICT,
            "archived_article_cannot_be_edited",
        ));
    }

    if input.headline.is_none()
        && input.summary.is_none()
        && input.category.is_none()
        && input.body.is_none()
        && input.is_breaking.is_none()
    {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "no_article_changes_supplied",
        ));
    }

    let headline = input.headline.map(|v| {
        let trimmed = v.trim().to_string();
        trimmed
    });
    if let Some(ref value) = headline {
        validate_headline(value)?;
    }
    if let Some(ref value) = input.category {
        validate_category(&state.pool, value.trim()).await?;
    }
    if let Some(ref value) = input.body {
        validate_body(value)?;
    }
    let summary = input.summary.map(|v| v.trim().to_string());
    if summary.as_ref().is_some_and(|s| s.chars().count() > 500) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "summary_too_long_max_500_characters",
        ));
    }

    let body = input
        .body
        .map(|v| serde_json::to_string(&v))
        .transpose()
        .map_err(|_| error(StatusCode::BAD_REQUEST, "body_is_not_valid_json"))?;
    let new_slug = headline.as_ref().map(|h| make_slug(h, article_id));

    record_article_revision(&mut tx, article_id, user_id).await?;

    let row = sqlx::query_as::<_, ArticleRow>(
        r#"UPDATE articles SET
             headline = COALESCE($1, headline),
             slug = COALESCE($2, slug),
             summary = COALESCE($3, summary),
             category = COALESCE($4, category),
             body = COALESCE($5, body),
             is_breaking = COALESCE($6, is_breaking),
             updated_at = NOW()
           WHERE id = $7
           RETURNING id, headline, slug, body, summary, category, featured_image_path,
                     status, is_breaking, author_id, published_by, published_at, created_at, updated_at"#
    )
    .bind(headline)
    .bind(new_slug)
    .bind(summary)
    .bind(input.category.map(|v| v.trim().to_string()))
    .bind(body)
    .bind(input.is_breaking)
    .bind(article_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "article_update_failed"))?;

    log_article_action_tx(
        &mut tx,
        user_id,
        "article.updated",
        article_id,
        serde_json::json!({"role": role}),
    )
    .await?;

    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;

    Ok(Json(row.into()))
}

async fn publish_article(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Path(article_id): Path<Uuid>,
) -> Result<Json<ArticleResponse>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;
    let existing = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT author_id, status FROM articles WHERE id = $1 FOR UPDATE",
    )
    .bind(article_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "article_not_found"))?;

    let (author_id, status) = existing;
    if role == "editor" && author_id != user_id {
        return Err(error(
            StatusCode::FORBIDDEN,
            "editors_can_only_publish_their_own_articles",
        ));
    }
    if status == "published" {
        return Err(error(StatusCode::CONFLICT, "article_already_published"));
    }
    if status == "archived" {
        return Err(error(
            StatusCode::CONFLICT,
            "archived_article_cannot_be_published",
        ));
    }

    record_article_revision(&mut tx, article_id, user_id).await?;

    let row = sqlx::query_as::<_, ArticleRow>(
        r#"UPDATE articles
           SET status = 'published', published_by = $1, published_at = NOW(), updated_at = NOW()
           WHERE id = $2 AND status = 'draft'
           RETURNING id, headline, slug, body, summary, category, featured_image_path,
                     status, is_breaking, author_id, published_by, published_at, created_at, updated_at"#
    )
    .bind(user_id)
    .bind(article_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::CONFLICT, "article_could_not_be_published"))?;

    log_article_action_tx(
        &mut tx,
        user_id,
        "article.published",
        article_id,
        serde_json::json!({"author_id": author_id, "published_by_role": role}),
    )
    .await?;

    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;

    Ok(Json(row.into()))
}

async fn upload_article_image(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Path(article_id): Path<Uuid>,
    mut multipart: Multipart,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let existing =
        sqlx::query_as::<_, (Uuid, String)>("SELECT author_id, status FROM articles WHERE id = $1")
            .bind(article_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "article_not_found"))?;
    let (author_id, status) = existing;

    if role == "editor" && (author_id != user_id || status != "draft") {
        return Err(error(
            StatusCode::FORBIDDEN,
            "editors_can_only_add_images_to_their_own_drafts",
        ));
    }
    if role == "main_admin" && status == "archived" {
        return Err(error(
            StatusCode::CONFLICT,
            "archived_article_cannot_be_changed",
        ));
    }

    let mut image_bytes: Option<Vec<u8>> = None;
    let mut declared_mime = String::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| error(StatusCode::BAD_REQUEST, "invalid_multipart_upload"))?
    {
        if field.name() == Some("image") {
            declared_mime = field.content_type().unwrap_or("").to_string();
            let bytes = field
                .bytes()
                .await
                .map_err(|_| error(StatusCode::BAD_REQUEST, "image_read_failed"))?;
            image_bytes = Some(bytes.to_vec());
            break;
        }
    }

    let bytes = image_bytes
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "multipart_field_image_required"))?;
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return Err(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "image_must_be_between_1_byte_and_5_mb",
        ));
    }

    let extension = detect_image_extension(&bytes).ok_or_else(|| {
        error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "only_valid_jpeg_png_and_webp_images_are_allowed",
        )
    })?;
    let expected_mime = match extension {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => unreachable!(),
    };
    if declared_mime != expected_mime {
        return Err(error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "image_content_type_does_not_match_file_content",
        ));
    }

    fs::create_dir_all(&state.uploads_dir).await.map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "image_storage_unavailable",
        )
    })?;
    let filename = format!("{}.{}", Uuid::new_v4(), extension);
    let disk_path = state.uploads_dir.join(&filename);
    fs::write(&disk_path, &bytes)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "image_storage_failed"))?;

    let public_path = format!("/uploads/images/{filename}");
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            let _ = fs::remove_file(&disk_path).await;
            return Err(error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"));
        }
    };

    let locked = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT author_id, status FROM articles WHERE id = $1 FOR UPDATE",
    )
    .bind(article_id)
    .fetch_optional(&mut *tx)
    .await;
    let Some((locked_author, locked_status)) = (match locked {
        Ok(value) => value,
        Err(_) => {
            let _ = tx.rollback().await;
            let _ = fs::remove_file(&disk_path).await;
            return Err(error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"));
        }
    }) else {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(StatusCode::NOT_FOUND, "article_not_found"));
    };

    if role == "editor" && (locked_author != user_id || locked_status != "draft") {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(
            StatusCode::FORBIDDEN,
            "editors_can_only_add_images_to_their_own_drafts",
        ));
    }
    if locked_status == "archived" {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(
            StatusCode::CONFLICT,
            "archived_article_cannot_be_changed",
        ));
    }

    if let Err(revision_error) = record_article_revision(&mut tx, article_id, user_id).await {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(revision_error);
    }

    if sqlx::query("UPDATE articles SET featured_image_path = $1, updated_at = NOW() WHERE id = $2")
        .bind(&public_path)
        .bind(article_id)
        .execute(&mut *tx)
        .await
        .is_err()
    {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "article_image_database_update_failed",
        ));
    }

    if let Err(audit_error) = log_article_action_tx(
        &mut tx,
        user_id,
        "article.image_uploaded",
        article_id,
        serde_json::json!({"path": public_path.clone()}),
    )
    .await
    {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(audit_error);
    }

    if tx.commit().await.is_err() {
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_commit_failed",
        ));
    }

    Ok(Json(serde_json::json!({
        "message": "image_uploaded",
        "article_id": article_id,
        "featured_image_path": public_path
    })))
}

async fn list_editor_articles(
    State(state): State<ArticleState>,
    headers: HeaderMap,
) -> Result<Json<Vec<EditorArticleSummary>>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;
    if role != "editor" {
        return Err(error(StatusCode::FORBIDDEN, "editor_account_required"));
    }

    let rows = sqlx::query_as::<_, EditorArticleSummary>(
        r#"SELECT id, headline, slug, category, status, is_breaking,
                  featured_image_path, published_at, created_at, updated_at
           FROM articles WHERE author_id = $1 ORDER BY created_at DESC"#,
    )
    .bind(user_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;
    Ok(Json(rows))
}

async fn list_admin_articles(
    State(state): State<ArticleState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AdminArticleSummary>>, (StatusCode, Json<ApiError>)> {
    let (_admin_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;
    if role != "main_admin" {
        return Err(error(StatusCode::FORBIDDEN, "main_admin_access_required"));
    }

    let rows = sqlx::query_as::<_, AdminArticleSummary>(
        r#"SELECT a.id, a.headline, a.slug, a.category, a.status, a.is_breaking,
                  a.author_id, author.username AS author_username,
                  author.display_name AS author_name, a.published_by,
                  publisher.username AS publisher_username,
                  publisher.display_name AS publisher_name,
                  a.published_at, a.created_at, a.updated_at
           FROM articles a
           JOIN users author ON author.id = a.author_id
           LEFT JOIN users publisher ON publisher.id = a.published_by
           ORDER BY a.created_at DESC"#,
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;
    Ok(Json(rows))
}

async fn archive_article(
    State(state): State<ArticleState>,
    headers: HeaderMap,
    Path(article_id): Path<Uuid>,
) -> Result<StatusCode, (StatusCode, Json<ApiError>)> {
    let (admin_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;
    if role != "main_admin" {
        return Err(error(StatusCode::FORBIDDEN, "main_admin_access_required"));
    }

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;
    record_article_revision(&mut tx, article_id, admin_id).await?;

    let result = sqlx::query(
        "UPDATE articles SET status = 'archived', updated_at = NOW() WHERE id = $1 AND status <> 'archived'"
    )
    .bind(article_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "article_archive_failed"))?;
    if result.rows_affected() == 0 {
        return Err(error(
            StatusCode::NOT_FOUND,
            "article_not_found_or_already_archived",
        ));
    }

    log_article_action_tx(
        &mut tx,
        admin_id,
        "article.archived",
        article_id,
        serde_json::json!({}),
    )
    .await?;
    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_public_articles(
    State(state): State<ArticleState>,
    Query(query): Query<PublicArticleQuery>,
) -> Result<Json<Vec<PublicArticleSummary>>, (StatusCode, Json<ApiError>)> {
    let q = query
        .q
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let category = query
        .category
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let limit = query.limit.unwrap_or(30).clamp(1, 100);

    let rows = sqlx::query_as::<_, PublicArticleRow>(
        r#"SELECT a.id, a.headline, a.slug, a.summary, a.category,
                  a.featured_image_path, a.is_breaking, u.display_name AS author_name,
                  a.published_at
           FROM articles a
           JOIN users u ON u.id = a.author_id
           WHERE a.status = 'published'
             AND ($1::text IS NULL OR a.headline ILIKE '%' || $1 || '%'
                  OR COALESCE(a.summary, '') ILIKE '%' || $1 || '%')
             AND ($2::text IS NULL OR a.category = $2)
           ORDER BY a.is_breaking DESC, a.published_at DESC
           LIMIT $3"#,
    )
    .bind(q)
    .bind(category)
    .bind(limit)
    .fetch_all(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

async fn get_public_article(
    State(state): State<ArticleState>,
    Path(slug): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    let row = sqlx::query_as::<_, PublicArticleDetailRow>(
        r#"SELECT a.id, a.headline, a.slug, a.body, a.summary, a.category,
                  a.featured_image_path, a.status, a.is_breaking, a.author_id,
                  a.published_by, a.published_at, a.created_at, a.updated_at,
                  author.display_name AS author_name,
                  publisher.display_name AS publisher_name
           FROM articles a
           JOIN users author ON author.id = a.author_id
           LEFT JOIN users publisher ON publisher.id = a.published_by
           WHERE a.slug = $1 AND a.status = 'published'"#,
    )
    .bind(slug)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "published_article_not_found"))?;

    let body = serde_json::from_str::<Value>(&row.body)
        .unwrap_or_else(|_| Value::String(row.body.clone()));
    Ok(Json(serde_json::json!({
        "article": {
            "id": row.id,
            "headline": row.headline,
            "slug": row.slug,
            "body": body,
            "summary": row.summary,
            "category": row.category,
            "featured_image_path": row.featured_image_path,
            "status": row.status,
            "is_breaking": row.is_breaking,
            "author_id": row.author_id,
            "published_by": row.published_by,
            "published_at": row.published_at,
            "created_at": row.created_at,
            "updated_at": row.updated_at
        },
        "author_name": row.author_name,
        "publisher_name": row.publisher_name
    })))
}

async fn list_public_categories(
    State(state): State<ArticleState>,
) -> Result<Json<Vec<String>>, (StatusCode, Json<ApiError>)> {
    let categories = sqlx::query_scalar::<_, String>(
        "SELECT name FROM categories WHERE is_active = TRUE ORDER BY name",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;
    Ok(Json(categories))
}

async fn log_article_action(
    pool: &PgPool,
    actor_id: Uuid,
    action: &'static str,
    article_id: Uuid,
    details: Value,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    sqlx::query(
        r#"INSERT INTO audit_logs (actor_id, action, entity_type, entity_id, details)
           VALUES ($1, $2, 'article', $3, $4)"#,
    )
    .bind(actor_id)
    .bind(action)
    .bind(article_id)
    .bind(details)
    .execute(pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_error"))?;
    Ok(())
}

fn validate_headline(headline: &str) -> Result<(), (StatusCode, Json<ApiError>)> {
    let count = headline.chars().count();
    if count < 5 || count > 240 {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "headline_must_be_5_to_240_characters",
        ));
    }
    Ok(())
}

async fn validate_category(
    pool: &PgPool,
    category: &str,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    let is_active = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM categories WHERE name = $1 AND is_active = TRUE)",
    )
    .bind(category)
    .fetch_one(pool)
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "category_validation_failed",
        )
    })?;

    if !is_active {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "unsupported_or_inactive_category",
        ));
    }

    Ok(())
}

fn validate_body(body: &Value) -> Result<(), (StatusCode, Json<ApiError>)> {
    let serialized = serde_json::to_string(body)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "body_is_not_valid_json"))?;
    if serialized.trim().is_empty() || serialized.chars().count() > MAX_ARTICLE_BODY_CHARS {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "article_body_empty_or_too_large",
        ));
    }
    Ok(())
}

fn clean_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn make_slug(headline: &str, id: Uuid) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for character in headline.to_lowercase().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() { "news-story" } else { slug };
    format!("{}-{}", base, &id.simple().to_string()[..8])
}

fn detect_image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\xFF\xD8\xFF") {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        Some("png")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn auth_error(status: StatusCode) -> (StatusCode, Json<ApiError>) {
    let message = match status {
        StatusCode::UNAUTHORIZED => "unauthorized_or_inactive_account",
        StatusCode::FORBIDDEN => "account_not_allowed_or_password_change_required",
        _ => "authentication_validation_failed",
    };
    error(status, message)
}

fn error(status: StatusCode, message: &'static str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message }))
}
