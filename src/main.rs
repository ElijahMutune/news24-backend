mod admin;
mod articles;
mod auth;
mod config;
mod db;
mod live;
mod pdf;
mod routes;

use anyhow::Context;
use axum::Router;
use std::net::SocketAddr;
use tower_http::{services::ServeDir, trace::TraceLayer};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "news24_backend=debug,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let settings = config::Settings::from_env()?;
    let pool = db::connect(&settings.database_url).await?;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("failed to run database migrations")?;

    let auth_state = auth::AuthState {
        pool: pool.clone(),
        jwt_secret: settings.jwt_secret.clone(),
    };
    let admin_state = admin::AdminState {
        pool: pool.clone(),
        jwt_secret: settings.jwt_secret.clone(),
    };
    let article_state = articles::ArticleState {
        pool: pool.clone(),
        jwt_secret: settings.jwt_secret.clone(),
        uploads_dir: std::path::PathBuf::from("uploads/images"),
    };
    let pdf_state = pdf::PdfState {
        pool: pool.clone(),
        jwt_secret: settings.jwt_secret.clone(),
        storage_dir: std::path::PathBuf::from("storage/pdfs"),
    };
    let live_state = live::LiveState { pool: pool.clone() };
    let app: Router = routes::router(pool)
        .nest("/api/auth", auth::router(auth_state))
        .nest("/api/pdf", pdf::router(pdf_state))
        .nest("/api/admin", admin::router(admin_state))
        .nest(
            "/api/admin/articles",
            articles::admin_router(article_state.clone()),
        )
        .nest(
            "/api/articles",
            articles::author_router(article_state.clone()),
        )
        .nest(
            "/api/editor",
            articles::editor_router(article_state.clone()),
        )
        .nest("/api/public", articles::public_router(article_state))
        .nest("/api/live", live::router(live_state))
        .nest_service("/uploads", ServeDir::new("uploads"))
        .layer(TraceLayer::new_for_http());

    let address: SocketAddr = format!("{}:{}", settings.host, settings.port)
        .parse()
        .context("HOST or PORT is invalid")?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!("NEWS24 API listening on http://{}", address);
    axum::serve(listener, app).await?;
    Ok(())
}
