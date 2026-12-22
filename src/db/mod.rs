pub mod models;
pub mod settings;

use std::path::Path;
use std::str::FromStr;

use anyhow::Context;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    SqlitePool,
};

use crate::config::BootstrapConfig;
use crate::util::{hash_password, new_id, now_unix};

const INIT_SQL: &str = include_str!("../../migrations/0001_init.sql");

pub async fn init_db(db_path: &Path, bootstrap: &BootstrapConfig) -> anyhow::Result<SqlitePool> {
    if let Some(parent) = db_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create db dir {}", parent.display()))?;
    }
    tokio::fs::create_dir_all(bootstrap.images_dir())
        .await
        .context("failed to create images cache dir")?;
    tokio::fs::create_dir_all(bootstrap.subtitles_dir())
        .await
        .context("failed to create subtitles dir")?;

    let url = format!("sqlite://{}", db_path.display());
    let opts = SqliteConnectOptions::from_str(&url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .with_context(|| format!("failed to connect sqlite at {}", db_path.display()))?;

    sqlx::raw_sql(INIT_SQL)
        .execute(&pool)
        .await
        .context("failed to apply initial schema")?;

    // Additive column migrations for existing databases
    let _ = sqlx::query("ALTER TABLE api_keys ADD COLUMN key_raw TEXT")
        .execute(&pool)
        .await;
    let _ = sqlx::query("ALTER TABLE save_tasks ADD COLUMN source_targets_json TEXT")
        .execute(&pool)
        .await;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS media_probe_cache (
            item_id TEXT PRIMARY KEY,
            streams_json TEXT NOT NULL,
            probed_at INTEGER NOT NULL
        )",
    )
    .execute(&pool)
    .await
    .context("failed to create media_probe_cache table")?;

    seed_initial_admin(&pool, bootstrap).await?;
    Ok(pool)
}

async fn seed_initial_admin(pool: &SqlitePool, bootstrap: &BootstrapConfig) -> anyhow::Result<()> {
    let admin_count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE is_admin = 1")
        .fetch_one(pool)
        .await?;
    if admin_count.0 > 0 {
        return Ok(());
    }

    let username = bootstrap.auth.username.trim();
    let username = if username.is_empty() { "admin" } else { username };

    // If a non-admin user with the bootstrap username already exists, promote it instead of failing.
    let existing: Option<(String,)> =
        sqlx::query_as("SELECT id FROM users WHERE username = ? LIMIT 1")
            .bind(username)
            .fetch_optional(pool)
            .await?;
    if let Some((uid,)) = existing {
        sqlx::query("UPDATE users SET is_admin = 1 WHERE id = ?")
            .bind(&uid)
            .execute(pool)
            .await?;
        tracing::info!(username = %username, "promoted existing user to admin");
        return Ok(());
    }

    let configured_pw = bootstrap.auth.password.trim();
    let password = if configured_pw.is_empty() || configured_pw == "change-me" {
        new_id()[..16].to_string()
    } else {
        configured_pw.to_string()
    };

    let id = new_id();
    let hash = hash_password(&password)?;
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, is_admin, created_at) VALUES (?, ?, ?, 1, ?)",
    )
    .bind(&id)
    .bind(username)
    .bind(&hash)
    .bind(now_unix())
    .execute(pool)
    .await?;

    println!("========================================================");
    println!("Created initial admin user:");
    println!("  Username: {username}");
    println!("  Password: {password}");
    println!("Please change this password after logging in.");
    println!("========================================================");
    tracing::warn!(
        username = %username,
        password = %password,
        "created initial admin user (change password after login)"
    );
    Ok(())
}
