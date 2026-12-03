use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::auth::{create_password_hash, require_main_admin};

#[derive(Clone)]
pub struct AdminState {
    pub pool: PgPool,
    pub jwt_secret: String,
}

pub fn router(state: AdminState) -> Router {
    Router::new()
        .route("/editors", get(list_editors).post(create_editor))
        .route("/editors/{id}/status", patch(set_editor_status))
        .route("/editors/{id}/reset-password", post(reset_editor_password))
        .route("/categories", get(list_categories).post(create_category))
        .route("/categories/{id}/status", patch(set_category_status))
        .route("/activity", get(list_activity))
        .with_state(state)
}

#[derive(Deserialize)]
struct ActivityQuery {
    limit: Option<i64>,
}

#[derive(FromRow, Serialize)]
struct ActivityRecord {
    id: Uuid,
    actor_id: Option<Uuid>,
    actor_username: Option<String>,
    actor_name: Option<String>,
    action: String,
    entity_type: String,
    entity_id: Option<Uuid>,
    details: Value,
    created_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize)]
struct EditorRecord {
    id: Uuid,
    username: String,
    display_name: String,
    email: Option<String>,
    is_active: bool,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct CreateEditorRequest {
    username: String,
    display_name: String,
    email: Option<String>,
}

#[derive(Serialize)]
struct CreateEditorResponse {
    message: &'static str,
    editor: EditorRecord,
    temporary_password: String,
    password_note: &'static str,
}

#[derive(Deserialize)]
struct EditorStatusRequest {
    is_active: bool,
}

#[derive(Serialize)]
struct ResetEditorPasswordResponse {
    message: &'static str,
    username: String,
    temporary_password: String,
    password_note: &'static str,
}

#[derive(Serialize)]
struct ErrorResponse {
    error: &'static str,
}
#[derive(FromRow, Serialize)]
struct CategoryRecord {
    id: Uuid,
    name: String,
    slug: String,
    description: Option<String>,
    is_active: bool,
    created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Deserialize)]
struct CreateCategoryRequest {
    name: String,
    description: Option<String>,
}

#[derive(Deserialize)]
struct CategoryStatusRequest {
    is_active: bool,
}

async fn list_editors(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Result<Json<Vec<EditorRecord>>, (StatusCode, Json<ErrorResponse>)> {
    require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(|status| auth_error(status))?;

    let editors = sqlx::query_as::<_, EditorRecord>(
        r#"SELECT id, username, display_name, email, is_active, created_at
           FROM users
           WHERE role = 'editor'
           ORDER BY created_at DESC"#,
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    Ok(Json(editors))
}

async fn create_editor(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Json(input): Json<CreateEditorRequest>,
) -> Result<(StatusCode, Json<CreateEditorResponse>), (StatusCode, Json<ErrorResponse>)> {
    let admin_id = require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(|status| auth_error(status))?;

    let username = input.username.trim().to_string();
    let display_name = input.display_name.trim().to_string();
    let email = input.email.and_then(|value| {
        let trimmed = value.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    });

    if username.len() < 3
        || username.len() > 50
        || !username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "username_must_be_3_to_50_ascii_letters_digits_or_._-_",
        ));
    }
    if display_name.is_empty() || display_name.chars().count() > 120 {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "display_name_required_max_120_characters",
        ));
    }
    if let Some(ref email_value) = email {
        if email_value.len() > 255
            || !email_value.contains('@')
            || email_value.chars().any(char::is_whitespace)
        {
            return Err(error(StatusCode::BAD_REQUEST, "email_address_invalid"));
        }
    }

    // A one-time high-entropy temporary password is generated server-side.
    // It is returned only in this response; the database stores its Argon2 hash.
    let mut random_bytes = [0u8; 24];
    OsRng.fill_bytes(&mut random_bytes);
    let temporary_password = random_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    let password_hash = create_password_hash(&temporary_password)
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "password_hash_failed"))?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    let editor = sqlx::query_as::<_, EditorRecord>(
        r#"INSERT INTO users
           (username, email, password_hash, display_name, role, must_change_password, is_active)
           VALUES ($1, $2, $3, $4, 'editor', TRUE, TRUE)
           RETURNING id, username, display_name, email, is_active, created_at"#,
    )
    .bind(&username)
    .bind(&email)
    .bind(&password_hash)
    .bind(&display_name)
    .fetch_one(&mut *tx)
    .await
    .map_err(|db_error| {
        let is_unique_violation = db_error
            .as_database_error()
            .and_then(|e| e.code())
            .as_deref()
            == Some("23505");
        if is_unique_violation {
            error(StatusCode::CONFLICT, "username_or_email_already_exists")
        } else {
            error(StatusCode::INTERNAL_SERVER_ERROR, "database_error")
        }
    })?;

    sqlx::query(
        r#"INSERT INTO audit_logs (actor_id, action, entity_type, entity_id, details)
           VALUES ($1, 'editor.created', 'user', $2, $3)"#,
    )
    .bind(admin_id)
    .bind(editor.id)
    .bind(serde_json::json!({ "username": editor.username }))
    .execute(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_error"))?;

    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;

    Ok((
        StatusCode::CREATED,
        Json(CreateEditorResponse {
            message: "editor_created",
            editor,
            temporary_password,
            password_note: "Copy this temporary password now. It is shown only once; the editor must change it at first login.",
        }),
    ))
}

async fn set_editor_status(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Path(editor_id): Path<Uuid>,
    Json(input): Json<EditorStatusRequest>,
) -> Result<Json<EditorRecord>, (StatusCode, Json<ErrorResponse>)> {
    let admin_id = require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(|status| auth_error(status))?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    let editor = sqlx::query_as::<_, EditorRecord>(
        r#"UPDATE users
           SET is_active = $1, token_version = token_version + 1, updated_at = NOW()
           WHERE id = $2 AND role = 'editor'
           RETURNING id, username, display_name, email, is_active, created_at"#,
    )
    .bind(input.is_active)
    .bind(editor_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "editor_not_found"))?;

    let action = if input.is_active {
        "editor.activated"
    } else {
        "editor.deactivated"
    };
    sqlx::query(
        r#"INSERT INTO audit_logs (actor_id, action, entity_type, entity_id, details)
           VALUES ($1, $2, 'user', $3, $4)"#,
    )
    .bind(admin_id)
    .bind(action)
    .bind(editor_id)
    .bind(serde_json::json!({ "is_active": input.is_active }))
    .execute(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_error"))?;

    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;

    Ok(Json(editor))
}

async fn list_categories(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CategoryRecord>>, (StatusCode, Json<ErrorResponse>)> {
    require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let categories = sqlx::query_as::<_, CategoryRecord>(
        r#"
        SELECT id, name, slug, description, is_active, created_at
        FROM categories
        ORDER BY LOWER(name)
        "#,
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: "could_not_load_categories",
            }),
        )
    })?;

    Ok(Json(categories))
}

async fn create_category(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Json(input): Json<CreateCategoryRequest>,
) -> Result<(StatusCode, Json<CategoryRecord>), (StatusCode, Json<ErrorResponse>)> {
    let admin_id = require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let name = input.name.trim();

    if name.is_empty() || name.len() > 80 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "category_name_must_be_between_1_and_80_characters",
            }),
        ));
    }

    let id = Uuid::new_v4();
    let slug = make_category_slug(name, id);

    let category = sqlx::query_as::<_, CategoryRecord>(
        r#"
        INSERT INTO categories (id, name, slug, description, created_by)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id, name, slug, description, is_active, created_at
        "#,
    )
    .bind(id)
    .bind(name)
    .bind(slug)
    .bind(
        input
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    )
    .bind(admin_id)
    .fetch_one(&state.pool)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .and_then(|db| db.code())
            .as_deref()
            == Some("23505")
        {
            (
                StatusCode::CONFLICT,
                Json(ErrorResponse {
                    error: "category_name_already_exists",
                }),
            )
        } else {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    error: "could_not_create_category",
                }),
            )
        }
    })?;

    sqlx::query(
        r#"
        INSERT INTO audit_logs (actor_id, action, entity_type, entity_id, details)
        VALUES ($1, 'category.created', 'category', $2, $3)
        "#,
    )
    .bind(admin_id)
    .bind(category.id)
    .bind(serde_json::json!({ "name": category.name }))
    .execute(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_error"))?;

    Ok((StatusCode::CREATED, Json(category)))
}

async fn set_category_status(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Path(category_id): Path<Uuid>,
    Json(input): Json<CategoryStatusRequest>,
) -> Result<Json<CategoryRecord>, (StatusCode, Json<ErrorResponse>)> {
    let admin_id = require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let category = sqlx::query_as::<_, CategoryRecord>(
        r#"
        UPDATE categories
        SET is_active = $2, updated_at = NOW()
        WHERE id = $1
        RETURNING id, name, slug, description, is_active, created_at
        "#,
    )
    .bind(category_id)
    .bind(input.is_active)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: "could_not_update_category",
            }),
        )
    })?
    .ok_or((
        StatusCode::NOT_FOUND,
        Json(ErrorResponse {
            error: "category_not_found",
        }),
    ))?;

    let action = if input.is_active {
        "category_activated"
    } else {
        "category_deactivated"
    };

    sqlx::query(
        r#"
        INSERT INTO audit_logs (actor_id, action, entity_type, entity_id, details)
        VALUES ($1, $2, 'category', $3, $4)
        "#,
    )
    .bind(admin_id)
    .bind(action)
    .bind(category.id)
    .bind(serde_json::json!({ "is_active": input.is_active }))
    .execute(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_error"))?;

    Ok(Json(category))
}

fn make_category_slug(name: &str, id: Uuid) -> String {
    let base = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");

    format!("{}-{}", base, &id.simple().to_string()[..8])
}
async fn reset_editor_password(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Path(editor_id): Path<Uuid>,
) -> Result<Json<ResetEditorPasswordResponse>, (StatusCode, Json<ErrorResponse>)> {
    let admin_id = require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let mut random_bytes = [0u8; 24];
    OsRng.fill_bytes(&mut random_bytes);

    let temporary_password = random_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    let password_hash = create_password_hash(&temporary_password)
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "password_hash_failed"))?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    let username = sqlx::query_scalar::<_, String>(
        r#"UPDATE users
           SET password_hash = $1,
               must_change_password = TRUE,
               token_version = token_version + 1,
               failed_login_attempts = 0,
               locked_until = NULL,
               updated_at = NOW()
           WHERE id = $2 AND role = 'editor'
           RETURNING username"#,
    )
    .bind(&password_hash)
    .bind(editor_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "editor_not_found"))?;

    sqlx::query(
        r#"INSERT INTO audit_logs
           (actor_id, action, entity_type, entity_id, details)
           VALUES ($1, 'editor.password_reset', 'user', $2, $3)"#,
    )
    .bind(admin_id)
    .bind(editor_id)
    .bind(serde_json::json!({ "username": username }))
    .execute(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_error"))?;

    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;

    Ok(Json(ResetEditorPasswordResponse {
        message: "editor_password_reset",
        username,
        temporary_password,
        password_note: "Copy this password now. It is shown only once. The editor must change it at next login.",
    }))
}
async fn list_activity(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Query(query): Query<ActivityQuery>,
) -> Result<Json<Vec<ActivityRecord>>, (StatusCode, Json<ErrorResponse>)> {
    require_main_admin(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    let limit = query.limit.unwrap_or(100).clamp(1, 250);
    let rows = sqlx::query_as::<_, ActivityRecord>(
        r#"SELECT a.id, a.actor_id,
                  u.username AS actor_username,
                  u.display_name AS actor_name,
                  a.action, a.entity_type, a.entity_id, a.details, a.created_at
           FROM audit_logs a
           LEFT JOIN users u ON u.id = a.actor_id
           ORDER BY a.created_at DESC
           LIMIT $1"#,
    )
    .bind(limit)
    .fetch_all(&state.pool)
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "activity_log_read_failed",
        )
    })?;

    Ok(Json(rows))
}

fn auth_error(status: StatusCode) -> (StatusCode, Json<ErrorResponse>) {
    let message = match status {
        StatusCode::UNAUTHORIZED => "unauthorized_or_inactive_account",
        StatusCode::FORBIDDEN => "main_admin_access_required",
        _ => "authentication_validation_failed",
    };
    error(status, message)
}

fn error(status: StatusCode, message: &'static str) -> (StatusCode, Json<ErrorResponse>) {
    (status, Json(ErrorResponse { error: message }))
}
