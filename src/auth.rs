use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Clone)]
pub struct AuthState {
    pub pool: PgPool,
    pub jwt_secret: String,
}

pub fn router(state: AuthState) -> Router {
    Router::new()
        .route("/login", post(login))
        .route("/change-password", post(change_password))
        .route("/logout", post(logout))
        .route("/me", get(me))
        .with_state(state)
}

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}
#[derive(Deserialize)]
struct ChangePasswordRequest {
    current_password: String,
    new_password: String,
}

#[derive(Serialize)]
struct AuthResponse {
    access_token: String,
    token_type: &'static str,
    expires_in: i64,
    must_change_password: bool,
    user: PublicUser,
}
#[derive(Serialize)]
struct PublicUser {
    id: Uuid,
    username: String,
    display_name: String,
    role: String,
}
#[derive(Serialize)]
struct ErrorResponse {
    error: &'static str,
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: String,
    username: String,
    role: String,
    must_change_password: bool,
    token_version: i32,
    exp: usize,
    iat: usize,
}

#[derive(FromRow)]
struct UserRow {
    id: Uuid,
    username: String,
    display_name: String,
    password_hash: String,
    role: String,
    must_change_password: bool,
    is_active: bool,
    token_version: i32,
    locked_until: Option<DateTime<Utc>>,
}

pub fn create_password_hash(password: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| anyhow::anyhow!(err.to_string()))
}

fn verify_password(password: &str, stored_hash: &str) -> bool {
    let Ok(hash) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok()
}

fn make_token(user: &UserRow, secret: &str) -> Result<String, StatusCode> {
    let now = Utc::now();
    let claims = Claims {
        sub: user.id.to_string(),
        username: user.username.clone(),
        role: user.role.clone(),
        must_change_password: user.must_change_password,
        token_version: user.token_version,
        iat: now.timestamp() as usize,
        exp: (now + Duration::hours(8)).timestamp() as usize,
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

fn decode_token(headers: &HeaderMap, secret: &str) -> Result<Claims, StatusCode> {
    let header = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let token = header
        .strip_prefix("Bearer ")
        .ok_or(StatusCode::UNAUTHORIZED)?;
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map(|d| d.claims)
    .map_err(|_| StatusCode::UNAUTHORIZED)
}

/// Validate the bearer token against the current database user record.
/// Database state is authoritative for account status, role, and password-change state.
/// Authenticate a bearer token and re-check current account state in PostgreSQL.
/// Returns the current user ID and role. A forced password change blocks other API work.
pub async fn authenticate_user(
    pool: &PgPool,
    headers: &HeaderMap,
    secret: &str,
) -> Result<(Uuid, String), StatusCode> {
    let claims = decode_token(headers, secret)?;
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| StatusCode::UNAUTHORIZED)?;

    let current = sqlx::query_as::<_, (String, bool, bool, i32)>(
        "SELECT role, is_active, must_change_password, token_version FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::UNAUTHORIZED)?;

    let (role, is_active, must_change_password, token_version) = current;
    if token_version != claims.token_version {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if !is_active {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if must_change_password {
        return Err(StatusCode::FORBIDDEN);
    }
    if role != "main_admin" && role != "editor" {
        return Err(StatusCode::FORBIDDEN);
    }

    Ok((user_id, role))
}

pub async fn require_main_admin(
    pool: &PgPool,
    headers: &HeaderMap,
    secret: &str,
) -> Result<Uuid, StatusCode> {
    let claims = decode_token(headers, secret)?;
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| StatusCode::UNAUTHORIZED)?;

    let current = sqlx::query_as::<_, (String, bool, bool, i32)>(
        "SELECT role, is_active, must_change_password, token_version FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::UNAUTHORIZED)?;

    let (role, is_active, must_change_password, token_version) = current;
    if token_version != claims.token_version {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if !is_active {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if role != "main_admin" {
        return Err(StatusCode::FORBIDDEN);
    }
    if must_change_password {
        return Err(StatusCode::FORBIDDEN);
    }

    Ok(user_id)
}

async fn login(
    State(state): State<AuthState>,
    Json(input): Json<LoginRequest>,
) -> Result<Json<AuthResponse>, (StatusCode, Json<ErrorResponse>)> {
    if input.username.trim().is_empty() || input.password.is_empty() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "username_and_password_required",
        ));
    }

    let user = sqlx::query_as::<_, UserRow>(
        "SELECT id, username, display_name, password_hash, role, must_change_password, is_active, token_version, locked_until FROM users WHERE username = $1"
    )
    .bind(input.username.trim())
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    let Some(mut user) = user else {
        return Err(error(StatusCode::UNAUTHORIZED, "invalid_credentials"));
    };

    if !user.is_active {
        return Err(error(StatusCode::UNAUTHORIZED, "invalid_credentials"));
    }

    if user
        .locked_until
        .as_ref()
        .is_some_and(|until| until > &Utc::now())
    {
        return Err(error(
            StatusCode::TOO_MANY_REQUESTS,
            "account_temporarily_locked_try_again_later",
        ));
    }

    if !verify_password(&input.password, &user.password_hash) {
        let locked_until = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            r#"UPDATE users
               SET failed_login_attempts = CASE
                     WHEN locked_until IS NOT NULL AND locked_until <= NOW() THEN 1
                     ELSE failed_login_attempts + 1
                   END,
                   locked_until = CASE
                     WHEN (
                       CASE
                         WHEN locked_until IS NOT NULL AND locked_until <= NOW() THEN 1
                         ELSE failed_login_attempts + 1
                       END
                     ) >= 5
                     THEN NOW() + INTERVAL '15 minutes'
                     ELSE NULL
                   END,
                   token_version = token_version + CASE
                     WHEN (
                       CASE
                         WHEN locked_until IS NOT NULL AND locked_until <= NOW() THEN 1
                         ELSE failed_login_attempts + 1
                       END
                     ) >= 5
                     THEN 1 ELSE 0
                   END,
                   updated_at = NOW()
               WHERE id = $1
               RETURNING locked_until"#,
        )
        .bind(user.id)
        .fetch_one(&state.pool)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

        if locked_until.is_some() {
            return Err(error(
                StatusCode::TOO_MANY_REQUESTS,
                "account_temporarily_locked_try_again_later",
            ));
        }

        return Err(error(StatusCode::UNAUTHORIZED, "invalid_credentials"));
    }

    user.token_version = sqlx::query_scalar::<_, i32>(
        "UPDATE users SET failed_login_attempts = 0, locked_until = NULL, updated_at = NOW() WHERE id = $1 RETURNING token_version"
    )
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    user.locked_until = None;

    let token = make_token(&user, &state.jwt_secret)
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "token_creation_failed"))?;

    Ok(Json(AuthResponse {
        access_token: token,
        token_type: "Bearer",
        expires_in: 28800,
        must_change_password: user.must_change_password,
        user: public_user(&user),
    }))
}

async fn change_password(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(input): Json<ChangePasswordRequest>,
) -> Result<Json<AuthResponse>, (StatusCode, Json<ErrorResponse>)> {
    let claims = decode_token(&headers, &state.jwt_secret).map_err(|s| error(s, "unauthorized"))?;
    let id = Uuid::parse_str(&claims.sub)
        .map_err(|_| error(StatusCode::UNAUTHORIZED, "invalid_token_subject"))?;

    if input.new_password.chars().count() < 12 {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "new_password_must_be_at_least_12_characters",
        ));
    }
    if input.new_password == input.current_password {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "new_password_must_be_different",
        ));
    }

    let mut user = sqlx::query_as::<_, UserRow>(
        "SELECT id, username, display_name, password_hash, role, must_change_password, is_active, token_version, locked_until FROM users WHERE id = $1"
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "user_not_found"))?;

    if !user.is_active || user.token_version != claims.token_version {
        return Err(error(StatusCode::UNAUTHORIZED, "unauthorized"));
    }

    if user
        .locked_until
        .as_ref()
        .is_some_and(|until| until > &Utc::now())
    {
        return Err(error(
            StatusCode::TOO_MANY_REQUESTS,
            "account_temporarily_locked_try_again_later",
        ));
    }

    if !verify_password(&input.current_password, &user.password_hash) {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "current_password_incorrect",
        ));
    }

    let hash = create_password_hash(&input.new_password)
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "password_hash_failed"))?;

    user.token_version = sqlx::query_scalar::<_, i32>(
        "UPDATE users SET password_hash = $1, must_change_password = FALSE, token_version = token_version + 1, failed_login_attempts = 0, locked_until = NULL, updated_at = NOW() WHERE id = $2 RETURNING token_version"
    )
    .bind(hash)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    user.must_change_password = false;
    user.locked_until = None;

    let token = make_token(&user, &state.jwt_secret)
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "token_creation_failed"))?;

    Ok(Json(AuthResponse {
        access_token: token,
        token_type: "Bearer",
        expires_in: 28800,
        must_change_password: false,
        user: public_user(&user),
    }))
}

async fn me(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ErrorResponse>)> {
    let claims = decode_token(&headers, &state.jwt_secret).map_err(|s| error(s, "unauthorized"))?;
    let id = Uuid::parse_str(&claims.sub)
        .map_err(|_| error(StatusCode::UNAUTHORIZED, "invalid_token_subject"))?;

    let user = sqlx::query_as::<_, UserRow>(
        "SELECT id, username, display_name, password_hash, role, must_change_password, is_active, token_version, locked_until FROM users WHERE id = $1"
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .filter(|u| u.is_active)
    .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "user_not_found_or_inactive"))?;

    if user.token_version != claims.token_version {
        return Err(error(StatusCode::UNAUTHORIZED, "unauthorized"));
    }

    Ok(Json(serde_json::json!({
        "user": public_user(&user),
        "must_change_password": user.must_change_password
    })))
}

async fn logout(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<StatusCode, (StatusCode, Json<ErrorResponse>)> {
    let claims = decode_token(&headers, &state.jwt_secret).map_err(|s| error(s, "unauthorized"))?;
    let id = Uuid::parse_str(&claims.sub)
        .map_err(|_| error(StatusCode::UNAUTHORIZED, "invalid_token_subject"))?;

    let result = sqlx::query(
        "UPDATE users SET token_version = token_version + 1, updated_at = NOW() WHERE id = $1 AND token_version = $2 AND is_active = TRUE"
    )
    .bind(id)
    .bind(claims.token_version)
    .execute(&state.pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    if result.rows_affected() != 1 {
        return Err(error(StatusCode::UNAUTHORIZED, "unauthorized"));
    }

    Ok(StatusCode::NO_CONTENT)
}
fn public_user(user: &UserRow) -> PublicUser {
    PublicUser {
        id: user.id,
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        role: user.role.clone(),
    }
}
fn error(status: StatusCode, message: &'static str) -> (StatusCode, Json<ErrorResponse>) {
    (status, Json(ErrorResponse { error: message }))
}
