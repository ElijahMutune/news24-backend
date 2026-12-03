use axum::{extract::State, http::StatusCode, routing::get, Json, Router};
use serde::Serialize;
use sqlx::PgPool;

pub fn router(pool: PgPool) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/api/health", get(health))
        .with_state(pool)
}

async fn root() -> Json<Message> {
    Json(Message {
        message: "NEWS24 API".into(),
    })
}

async fn health(State(pool): State<PgPool>) -> (StatusCode, Json<HealthResponse>) {
    let ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&pool)
        .await
        .is_ok();
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(HealthResponse {
            status: if ok { "ok" } else { "degraded" },
            database: if ok { "connected" } else { "unavailable" },
        }),
    )
}

#[derive(Serialize)]
struct Message {
    message: String,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    database: &'static str,
}
