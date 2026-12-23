use std::collections::HashMap;

use sqlx::SqlitePool;

use crate::config::{BootstrapConfig, RuntimeSettings};
use crate::util::{new_id, now_unix};

pub const KEY_SERVER_ID: &str = "server.id";
pub const KEY_SERVER_NAME: &str = "server.name";
pub const KEY_QUARK_COOKIE: &str = "quark.cookie";
pub const KEY_QUARK_UA: &str = "quark.user_agent";
pub const KEY_QUARK_REFERER: &str = "quark.referer";
pub const KEY_LINK_CACHE_TTL: &str = "quark.link_cache_ttl_secs";
pub const KEY_LINK_CACHE_CAP: &str = "quark.link_cache_capacity";
pub const KEY_SCAN_RATE_LIMIT: &str = "quark.scan_rate_limit_ms";
pub const KEY_PROXY_TIMEOUT: &str = "streaming.proxy_connect_timeout_secs";
pub const KEY_PROXY_CONCURRENT: &str = "streaming.proxy_max_concurrent";
pub const KEY_PROXY_CHUNK_SIZE_MB: &str = "streaming.proxy_chunk_size_mb";
pub const KEY_PROXY_CHUNK_CONC: &str = "streaming.proxy_chunk_concurrency";
pub const KEY_PROXY_CACHE_SIZE_MB: &str = "streaming.proxy_cache_size_mb";
pub const KEY_PROXY_CACHE_IDLE_CLEAR_SECS: &str = "streaming.proxy_cache_idle_clear_secs";
pub const KEY_PROXY_RATE_LIMIT_MBPS: &str = "streaming.proxy_rate_limit_mbps";
pub const KEY_ENABLE_TRANSCODE_SOURCES: &str = "streaming.enable_transcode_sources";
pub const KEY_ENABLE_AUDIO_TRANSCODE: &str = "streaming.enable_audio_transcode";
pub const KEY_TRANSCODE_MODE: &str = "streaming.transcode_mode";
pub const KEY_FFMPEG_MAX_CONCURRENT: &str = "streaming.ffmpeg_max_concurrent";
pub const KEY_FFMPEG_MAX_THREADS: &str = "streaming.ffmpeg_max_threads";
pub const KEY_FFMPEG_MAX_HEIGHT: &str = "streaming.ffmpeg_max_height";
pub const KEY_SCAN_INTERVAL: &str = "sync.scan_interval_secs";
pub const KEY_WEBHOOK_DEBOUNCE: &str = "sync.webhook_debounce_secs";
pub const KEY_WEBHOOK_DELAY: &str = "sync.webhook_delay_secs";
pub const KEY_TMDB_API_KEY: &str = "metadata.tmdb_api_key";
pub const KEY_TMDB_BASE_URL: &str = "metadata.tmdb_base_url";
pub const KEY_OS_API_KEY: &str = "opensubtitles.api_key";
pub const KEY_OS_USERNAME: &str = "opensubtitles.username";
pub const KEY_OS_PASSWORD: &str = "opensubtitles.password";
pub const KEY_OS_LANGUAGES: &str = "opensubtitles.languages";

pub async fn get_all(pool: &SqlitePool) -> anyhow::Result<HashMap<String, String>> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM app_settings")
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().collect())
}

pub async fn set(pool: &SqlitePool, key: &str, value: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn load_runtime_settings(
    pool: &SqlitePool,
    bootstrap: &BootstrapConfig,
) -> anyhow::Result<RuntimeSettings> {
    let map = get_all(pool).await?;
    let server_id = match map.get(KEY_SERVER_ID) {
        Some(id) if !id.is_empty() => id.clone(),
        _ => {
            let id = new_id();
            set(pool, KEY_SERVER_ID, &id).await?;
            id
        }
    };

    let mut s = RuntimeSettings::defaults(server_id, bootstrap.server.server_name.clone());

    if let Some(v) = map.get(KEY_SERVER_NAME) {
        if !v.is_empty() {
            s.server_name = v.clone();
        }
    }
    if let Some(v) = map.get(KEY_QUARK_COOKIE) {
        s.quark_cookie = v.clone();
    }
    if let Some(v) = map.get(KEY_QUARK_UA) {
        if !v.is_empty() {
            s.quark_user_agent = v.clone();
        }
    }
    if let Some(v) = map.get(KEY_QUARK_REFERER) {
        if !v.is_empty() {
            s.quark_referer = v.clone();
        }
    }
    if let Some(v) = map.get(KEY_LINK_CACHE_TTL).and_then(|x| x.parse().ok()) {
        s.link_cache_ttl_secs = v;
    }
    if let Some(v) = map.get(KEY_LINK_CACHE_CAP).and_then(|x| x.parse().ok()) {
        s.link_cache_capacity = v;
    }
    if let Some(v) = map.get(KEY_SCAN_RATE_LIMIT).and_then(|x| x.parse().ok()) {
        s.scan_rate_limit_ms = v;
    }
    if let Some(v) = map.get(KEY_PROXY_TIMEOUT).and_then(|x| x.parse().ok()) {
        s.proxy_connect_timeout_secs = v;
    }
    if let Some(v) = map.get(KEY_PROXY_CONCURRENT).and_then(|x| x.parse().ok()) {
        s.proxy_max_concurrent = v;
    }
    if let Some(v) = map.get(KEY_PROXY_CHUNK_SIZE_MB).and_then(|x| x.parse::<usize>().ok()) {
        s.proxy_chunk_size_mb = v.clamp(2, 32);
    }
    if let Some(v) = map.get(KEY_PROXY_CHUNK_CONC).and_then(|x| x.parse::<usize>().ok()) {
        s.proxy_chunk_concurrency = v.clamp(0, 16);
    }
    if let Some(v) = map.get(KEY_PROXY_CACHE_SIZE_MB).and_then(|x| x.parse::<usize>().ok()) {
        s.proxy_cache_size_mb = v.clamp(0, 4096);
    }
    if let Some(v) = map.get(KEY_PROXY_CACHE_IDLE_CLEAR_SECS).and_then(|x| x.parse::<u64>().ok()) {
        s.proxy_cache_idle_clear_secs = v.clamp(0, 86400);
    }
    if let Some(v) = map.get(KEY_PROXY_RATE_LIMIT_MBPS).and_then(|x| x.parse::<u64>().ok()) {
        s.proxy_rate_limit_mbps = v.clamp(0, 500);
    }
    if let Some(v) = map.get(KEY_ENABLE_TRANSCODE_SOURCES) {
        s.enable_transcode_sources = matches!(v.as_str(), "1" | "true" | "yes");
    }
    if let Some(v) = map.get(KEY_ENABLE_AUDIO_TRANSCODE) {
        s.enable_audio_transcode = matches!(v.as_str(), "1" | "true" | "yes");
    }
    if let Some(v) = map.get(KEY_TRANSCODE_MODE) {
        if matches!(v.as_str(), "hybrid" | "quark_only" | "local_only" | "off") {
            s.transcode_mode = v.clone();
        }
    }
    if let Some(v) = map.get(KEY_FFMPEG_MAX_CONCURRENT).and_then(|x| x.parse::<usize>().ok()) {
        s.ffmpeg_max_concurrent = v.clamp(1, 4);
    }
    if let Some(v) = map.get(KEY_FFMPEG_MAX_THREADS).and_then(|x| x.parse::<usize>().ok()) {
        s.ffmpeg_max_threads = v.clamp(1, 16);
    }
    if let Some(v) = map.get(KEY_FFMPEG_MAX_HEIGHT).and_then(|x| x.parse::<u32>().ok()) {
        s.ffmpeg_max_height = v.clamp(360, 2160);
    }
    if let Some(v) = map.get(KEY_SCAN_INTERVAL).and_then(|x| x.parse().ok()) {
        s.scan_interval_secs = v;
    }
    if let Some(v) = map.get(KEY_WEBHOOK_DEBOUNCE).and_then(|x| x.parse().ok()) {
        s.webhook_debounce_secs = v;
    }
    if let Some(v) = map.get(KEY_WEBHOOK_DELAY).and_then(|x| x.parse().ok()) {
        s.webhook_delay_secs = v;
    }
    if let Some(v) = map.get(KEY_TMDB_API_KEY) {
        s.tmdb_api_key = v.clone();
    }
    if let Some(v) = map.get(KEY_TMDB_BASE_URL) {
        if !v.is_empty() {
            s.tmdb_base_url = v.clone();
        }
    }
    if let Some(v) = map.get(KEY_OS_API_KEY) {
        s.opensubtitles_api_key = v.clone();
    }
    if let Some(v) = map.get(KEY_OS_USERNAME) {
        s.opensubtitles_username = v.clone();
    }
    if let Some(v) = map.get(KEY_OS_PASSWORD) {
        s.opensubtitles_password = v.clone();
    }
    if let Some(v) = map.get(KEY_OS_LANGUAGES) {
        if !v.trim().is_empty() {
            s.opensubtitles_languages = v.clone();
        }
    }
    // Environment variable overrides (highest priority)
    if let Ok(v) = std::env::var("QTJ_QUARK_COOKIE") {
        if !v.is_empty() {
            s.quark_cookie = v;
        }
    }
    if let Ok(v) = std::env::var("QTJ_TMDB_API_KEY") {
        if !v.is_empty() {
            s.tmdb_api_key = v;
        }
    }
    if let Ok(v) = std::env::var("QTJ_TMDB_BASE_URL") {
        if !v.is_empty() {
            s.tmdb_base_url = v;
        }
    }

    Ok(s)
}
