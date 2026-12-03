use anyhow::{bail, Context};
use news24_backend::auth::create_password_hash;
use sqlx::postgres::PgPoolOptions;
use std::io::{self, Write};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let url = std::env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect(&url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'main_admin'")
        .fetch_one(&pool)
        .await?;
    if count > 0 {
        bail!("A Main Admin already exists.");
    }

    let username = prompt("Main Admin username: ")?;
    let display_name = prompt("Display name: ")?;
    if username.is_empty() || display_name.is_empty() {
        bail!("Username and display name are required.");
    }
    let password = rpassword::prompt_password("Password (minimum 12 characters): ")?;
    let confirm = rpassword::prompt_password("Confirm password: ")?;
    if password != confirm {
        bail!("Passwords do not match.");
    }
    if password.chars().count() < 12 {
        bail!("Password must be at least 12 characters.");
    }

    let hash = create_password_hash(&password)?;
    sqlx::query("INSERT INTO users (username, display_name, password_hash, role, must_change_password, is_active) VALUES ($1, $2, $3, 'main_admin', FALSE, TRUE)")
        .bind(username).bind(display_name).bind(hash).execute(&pool).await
        .context("Could not create Main Admin; username may already exist")?;
    println!("Main Admin account created successfully.");
    Ok(())
}
fn prompt(label: &str) -> anyhow::Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    Ok(value.trim().to_string())
}
