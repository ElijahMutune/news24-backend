use axum::{
    extract::State,
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use futures_util::Stream;
use serde::Serialize;
use sqlx::{postgres::PgListener, FromRow, PgPool};
use std::{convert::Infallible, time::Duration};
use tokio::time::sleep;
use uuid::Uuid;

#[derive(Clone)]
pub struct LiveState {
    pub pool: PgPool,
}

pub fn router(state: LiveState) -> Router {
    Router::new()
        .route("/breaking", get(breaking_news))
        .route("/stream", get(news_stream))
        .with_state(state)
}

#[derive(FromRow, Serialize)]
struct BreakingArticle {
    id: Uuid,
    headline: String,
    slug: String,
    summary: Option<String>,
    category: String,
    featured_image_path: Option<String>,
    author_name: String,
    published_at: DateTime<Utc>,
}

async fn breaking_news(
    State(state): State<LiveState>,
) -> Result<Json<Vec<BreakingArticle>>, StatusCode> {
    let articles = sqlx::query_as::<_, BreakingArticle>(
        r#"
        SELECT
            a.id,
            a.headline,
            a.slug,
            a.summary,
            a.category,
            a.featured_image_path,
            u.display_name AS author_name,
            a.published_at
        FROM articles a
        JOIN users u ON u.id = a.author_id
        WHERE a.status = 'published'
          AND a.is_breaking = TRUE
        ORDER BY a.published_at DESC
        LIMIT 30
        "#,
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(articles))
}

async fn news_stream(
    State(state): State<LiveState>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let pool = state.pool.clone();
    let stream = async_stream::stream! {
        loop {
            let mut listener = match PgListener::connect_with(&pool).await {
                Ok(listener) => listener,
                Err(error) => {
                    tracing::error!("NEWS24 notification listener reconnect failed: {}", error);
                    yield Ok(Event::default().event("stream_status").data("reconnecting"));
                    sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };

            if let Err(error) = listener.listen("news24_article_events").await {
                tracing::error!("NEWS24 notification subscription failed: {}", error);
                yield Ok(Event::default().event("stream_status").data("reconnecting"));
                sleep(Duration::from_secs(2)).await;
                continue;
            }

            tracing::info!("NEWS24 PostgreSQL notification listener connected");
            yield Ok(Event::default().event("stream_status").data("connected"));

            loop {
                match listener.recv().await {
                    Ok(notification) => {
                        yield Ok(Event::default()
                            .event("news_update")
                            .data(notification.payload().to_string()));
                    }
                    Err(error) => {
                        tracing::error!("NEWS24 notification listener lost; reconnecting: {}", error);
                        break;
                    }
                }
            }

            sleep(Duration::from_secs(2)).await;
        }
    };

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
