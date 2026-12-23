pub mod save;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::api::auth::require_admin;
use crate::db::models::{BgTaskRow, LibraryRow, MediaItemRow, TaskLogRow};
use crate::db::settings;
use crate::library::scanner::{schedule_debounced_sync, spawn_sync};
use crate::library::scraper::{
    bind_tmdb, fetch_tv_season_episodes, fetch_tv_seasons, remap_series_season, search_tmdb,
};
use crate::quark::{QuarkConfig, QuarkDriver};
use crate::state::AppState;
use crate::tasks::{cancel_task, finish_task, start_task};
use crate::util::{mask_secret, new_id, now_unix};

const ADMIN_HTML: &str = include_str!("../../admin/dist/index.html");

pub fn admin_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/admin", get(admin_page))
        .route("/admin/", get(admin_page))
        .route("/admin/api/status", get(status))
        .route("/admin/api/quark/config", get(get_quark_config).put(update_quark_config))
        .route("/admin/api/quark/test", post(test_quark))
        .route("/admin/api/quark/dirs", get(list_quark_dirs))
        .route("/admin/api/quark/files", get(list_quark_files))
        .route("/admin/api/quark/files/delete", post(delete_quark_files))
        .route("/admin/api/quark/cache/clear", post(clear_quark_cache))
        .route("/admin/api/libraries", get(list_libraries).post(create_library))
        .route(
            "/admin/api/libraries/{id}",
            put(update_library).delete(delete_library),
        )
        .route("/admin/api/libraries/{id}/scan", post(scan_library))
        // Auto-save (share link save + recurring subscriptions)
        .route("/admin/api/save/parse", post(save::parse_share))
        .route("/admin/api/save/execute", post(save::execute_save))
        .route("/admin/api/save/tasks", get(save::list_save_tasks))
        .route(
            "/admin/api/save/tasks/{id}",
            put(save::update_save_task).delete(save::delete_save_task),
        )
        .route("/admin/api/save/tasks/{id}/run", post(save::run_save_task_now))
        // Streaming (proxy-only)
        .route(
            "/admin/api/streaming/config",
            get(get_streaming_config).put(update_streaming_config),
        )
        .route("/admin/api/streaming/active", get(list_active_streams))
        .route("/admin/api/streaming/active/{id}", delete(kill_active_stream))
        .route("/admin/api/streaming/item-info/{item_id}", get(get_stream_item_info))
        .route("/admin/api/streaming/cache/clear", post(clear_chunk_cache))
        .route(
            "/admin/api/sync/config",
            get(get_sync_config).put(update_sync_config),
        )
        // Metadata & scraping
        .route(
            "/admin/api/metadata/config",
            get(get_metadata_config).put(update_metadata_config),
        )
        .route("/admin/api/metadata/stats", get(metadata_stats))
        .route("/admin/api/metadata/search", get(metadata_search))
        .route("/admin/api/metadata/tv/{tmdb_id}/seasons", get(metadata_tv_seasons))
        .route(
            "/admin/api/metadata/tv/{tmdb_id}/season/{season_number}/episodes",
            get(metadata_tv_season_episodes),
        )
        .route("/admin/api/metadata/scrape-all", post(scrape_all_metadata))
        .route("/admin/api/metadata/cache/clear", post(clear_image_cache))
        .route("/admin/api/items", get(admin_list_items))
        .route("/admin/api/items/{id}", patch(admin_patch_item))
        .route("/admin/api/items/{id}/detail", get(admin_item_detail))
        .route("/admin/api/items/{id}/bind", post(admin_bind_item))
        .route("/admin/api/items/{id}/remap-season", post(admin_remap_season))
        .route("/admin/api/items/{id}/offset-episodes", post(admin_offset_episodes))
        .route("/admin/api/items/{id}/rescrape", post(admin_rescrape_item))
        .route("/admin/api/items/{id}/metadata", delete(admin_clear_item_metadata))
        .route("/admin/api/episodes/{id}", patch(admin_patch_episode))
        // Subtitles (OpenSubtitles)
        .route(
            "/admin/api/subtitles/config",
            get(get_subtitles_config).put(update_subtitles_config),
        )
        .route("/admin/api/subtitles/fetch-all", post(fetch_all_subtitles))
        .route("/admin/api/metrics/network", get(get_network_metrics))
        .route("/admin/api/items/{id}/subtitles/search", get(search_item_subtitles))
        .route("/admin/api/items/{id}/subtitles/download", post(download_item_subtitle))
        .route("/admin/api/items/{id}/subtitles/auto", post(auto_fetch_item_subtitles))
        .route("/admin/api/subtitles/{sub_id}", delete(delete_subtitle))
        // Unified background tasks
        .route("/admin/api/tasks", get(list_bg_tasks))
        .route("/admin/api/tasks/clear", delete(clear_bg_tasks))
        .route("/admin/api/tasks/{id}/logs", get(get_bg_task_logs))
        .route("/admin/api/tasks/{id}/cancel", post(cancel_bg_task))
        // User management
        .route("/admin/api/users", get(list_users).post(create_user))
        .route("/admin/api/users/{id}/password", put(update_user_password))
        .route("/admin/api/users/{id}", delete(delete_user))
        .route("/admin/api/logs", get(get_logs))
        .route("/admin/api/debug/probe", post(debug_probe))
}

async fn admin_page() -> Html<&'static str> {
    Html(ADMIN_HTML)
}

async fn status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    let health = state.quark.health_snapshot().await;
    let cache = state.quark.cache_stats().await;
    let chunk_cache = state.chunk_cache.stats().await;
    let active_streams = state.active_streams.read().await.len();
    let running_tasks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bg_tasks WHERE status='running'")
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
    let lib_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM libraries")
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
    let series_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM media_items WHERE item_type='Series'")
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);
    let episode_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM media_items WHERE item_type='Episode'")
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);
    let movie_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM media_items WHERE item_type='Movie'")
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);

    Json(json!({
        "server_id": s.server_id,
        "server_name": s.server_name,
        "uptime_secs": state.started_at.elapsed().as_secs(),
        "stream_mode": "proxy",
        "cookie_configured": !s.quark_cookie.trim().is_empty(),
        "quark_health": health,
        "link_cache": cache,
        "chunk_cache": chunk_cache,
        "active_streams": active_streams,
        "running_tasks": running_tasks,
        "counts": {
            "libraries": lib_count,
            "movies": movie_count,
            "series": series_count,
            "episodes": episode_count
        }
    }))
    .into_response()
}

async fn get_quark_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    Json(json!({
        "cookie_configured": !s.quark_cookie.trim().is_empty(),
        "cookie_masked": mask_secret(&s.quark_cookie),
        "cookie": s.quark_cookie,
        "user_agent": s.quark_user_agent,
        "referer": s.quark_referer,
        "link_cache_ttl_secs": s.link_cache_ttl_secs,
        "link_cache_capacity": s.link_cache_capacity,
        "scan_rate_limit_ms": s.scan_rate_limit_ms
    }))
    .into_response()
}

#[derive(Deserialize)]
struct UpdateQuarkConfigReq {
    cookie: Option<String>,
    user_agent: Option<String>,
    referer: Option<String>,
    link_cache_ttl_secs: Option<u64>,
    link_cache_capacity: Option<usize>,
    scan_rate_limit_ms: Option<u64>,
}

async fn update_quark_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdateQuarkConfigReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mut s = state.settings.write().await;
    if let Some(c) = req.cookie {
        let trimmed = c.trim().to_string();
        if !trimmed.is_empty() {
            s.quark_cookie = trimmed.clone();
            let _ = settings::set(&state.db, settings::KEY_QUARK_COOKIE, &trimmed).await;
        }
    }
    if let Some(ua) = req.user_agent {
        if !ua.trim().is_empty() {
            s.quark_user_agent = ua.trim().to_string();
            let _ = settings::set(&state.db, settings::KEY_QUARK_UA, &s.quark_user_agent).await;
        }
    }
    if let Some(r) = req.referer {
        if !r.trim().is_empty() {
            s.quark_referer = r.trim().to_string();
            let _ = settings::set(&state.db, settings::KEY_QUARK_REFERER, &s.quark_referer).await;
        }
    }
    if let Some(ttl) = req.link_cache_ttl_secs {
        s.link_cache_ttl_secs = ttl.max(10);
        let _ = settings::set(
            &state.db,
            settings::KEY_LINK_CACHE_TTL,
            &s.link_cache_ttl_secs.to_string(),
        )
        .await;
    }
    if let Some(cap) = req.link_cache_capacity {
        s.link_cache_capacity = cap.max(16);
        let _ = settings::set(
            &state.db,
            settings::KEY_LINK_CACHE_CAP,
            &s.link_cache_capacity.to_string(),
        )
        .await;
    }
    if let Some(ms) = req.scan_rate_limit_ms {
        s.scan_rate_limit_ms = ms;
        let _ = settings::set(
            &state.db,
            settings::KEY_SCAN_RATE_LIMIT,
            &s.scan_rate_limit_ms.to_string(),
        )
        .await;
    }
    let qcfg = QuarkConfig {
        cookie: s.quark_cookie.clone(),
        user_agent: s.quark_user_agent.clone(),
        referer: s.quark_referer.clone(),
        scan_rate_limit_ms: s.scan_rate_limit_ms,
    };
    let cap = s.link_cache_capacity;
    let ttl = s.link_cache_ttl_secs;
    drop(s);

    let has_cookie = !qcfg.cookie.trim().is_empty();
    state.quark.update_config(qcfg, cap, ttl).await;
    if has_cookie {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = st.quark.test_connection().await;
        });
    }
    state
        .push_log("info", "admin", "Updated Quark configuration")
        .await;
    Json(json!({ "ok": true })).into_response()
}

async fn test_quark(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    match state.quark.test_connection().await {
        Ok(count) => Json(json!({ "ok": true, "root_items": count })).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn list_quark_dirs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let fid = query.get("fid").map(|s| s.as_str()).unwrap_or("0");
    match state.quark.list_dir_all(fid).await {
        Ok(items) => {
            let dirs: Vec<Value> = items
                .into_iter()
                .filter(|i| i.dir)
                .map(|i| {
                    json!({
                        "fid": i.fid,
                        "name": i.file_name,
                        "updated_at": i.updated_at
                    })
                })
                .collect();
            Json(json!({ "fid": fid, "dirs": dirs })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn list_quark_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let fid = query.get("fid").map(|s| s.as_str()).unwrap_or("0");
    let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    let lib_names: HashMap<String, String> =
        libs.iter().map(|l| (l.id.clone(), l.name.clone())).collect();

    match state.quark.list_dir_all(fid).await {
        Ok(items) => {
            let mut out = Vec::with_capacity(items.len());
            for i in items {
                let mut linked: Vec<String> = Vec::new();
                for l in &libs {
                    if l.quark_fid == i.fid {
                        linked.push(l.name.clone());
                    }
                }
                let ref_libs: Vec<(String,)> = sqlx::query_as(
                    "SELECT DISTINCT library_id FROM media_items WHERE quark_fid = ? OR parent_fid = ?",
                )
                .bind(&i.fid)
                .bind(&i.fid)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
                for (lid,) in ref_libs {
                    if let Some(name) = lib_names.get(&lid) {
                        if !linked.contains(name) {
                            linked.push(name.clone());
                        }
                    }
                }
                out.push(json!({
                    "fid": i.fid,
                    "pdir_fid": i.pdir_fid,
                    "name": i.file_name,
                    "dir": i.dir,
                    "size": i.size,
                    "updated_at": i.updated_at,
                    "linked_libraries": linked
                }));
            }
            Json(json!({ "fid": fid, "items": out })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct DeleteQuarkFileItem {
    fid: String,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
struct DeleteQuarkFilesReq {
    #[serde(default)]
    fids: Vec<String>,
    #[serde(default)]
    items: Vec<DeleteQuarkFileItem>,
}

async fn delete_quark_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<DeleteQuarkFilesReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mut fids: Vec<String> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    for it in &req.items {
        let f = it.fid.trim();
        if !f.is_empty() && !fids.contains(&f.to_string()) {
            fids.push(f.to_string());
        }
        if let Some(p) = it.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            paths.push(p.to_string());
        }
    }
    for f in &req.fids {
        let f = f.trim();
        if !f.is_empty() && !fids.contains(&f.to_string()) {
            fids.push(f.to_string());
        }
    }
    if fids.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "请选择要删除的文件或目录" })),
        )
            .into_response();
    }

    if let Err(e) = state.quark.delete_files(&fids).await {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response();
    }

    // Find affected libraries & remove matching local records immediately, then trigger full sync
    let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    let mut affected_libs: Vec<LibraryRow> = Vec::new();
    let mut mark_lib = |lib: &LibraryRow| {
        if !affected_libs.iter().any(|x| x.id == lib.id) {
            affected_libs.push(lib.clone());
        }
    };

    for fid in &fids {
        let refs: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT id, library_id, item_type FROM media_items WHERE quark_fid = ? OR parent_fid = ?",
        )
        .bind(fid)
        .bind(fid)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        for (mid, lid, mtype) in refs {
            if let Some(l) = libs.iter().find(|x| x.id == lid) {
                mark_lib(l);
            }
            if mtype == "Series" {
                let _ = sqlx::query("DELETE FROM media_items WHERE series_id = ?")
                    .bind(&mid)
                    .execute(&state.db)
                    .await;
            }
            let _ = sqlx::query("DELETE FROM media_items WHERE id = ?")
                .bind(&mid)
                .execute(&state.db)
                .await;
        }
        for l in &libs {
            if l.quark_fid == *fid {
                mark_lib(l);
            }
        }
    }

    // Also match libraries by deleted path prefix (handles deleting nested or container folders)
    for p in &paths {
        let p_norm = p.trim().trim_matches('/').to_ascii_lowercase();
        for l in &libs {
            let lp = l.quark_path.trim().trim_matches('/').to_ascii_lowercase();
            if !lp.is_empty() && (p_norm == lp || p_norm.starts_with(&format!("{lp}/")) || lp.starts_with(&format!("{p_norm}/"))) {
                mark_lib(l);
            }
        }
    }

    // Prune orphaned empty Season / Series rows across affected libraries and trigger background rescan
    let mut affected_names: Vec<String> = Vec::new();
    for l in &affected_libs {
        let _ = sqlx::query(
            "DELETE FROM media_items WHERE library_id = ? AND item_type = 'Season'
             AND NOT EXISTS (SELECT 1 FROM media_items c WHERE c.season_id = media_items.id AND c.item_type = 'Episode')",
        )
        .bind(&l.id)
        .execute(&state.db)
        .await;
        let _ = sqlx::query(
            "DELETE FROM media_items WHERE library_id = ? AND item_type = 'Series'
             AND NOT EXISTS (SELECT 1 FROM media_items c WHERE c.series_id = media_items.id AND c.item_type = 'Episode')",
        )
        .bind(&l.id)
        .execute(&state.db)
        .await;
        affected_names.push(l.name.clone());
        spawn_sync(state.clone(), l.id.clone(), None, None, "file_delete".to_string());
    }

    state
        .push_log(
            "info",
            "admin",
            format!(
                "Deleted {} Quark item(s), triggered sync for {} library(ies)",
                fids.len(),
                affected_libs.len()
            ),
        )
        .await;

    Json(json!({
        "ok": true,
        "deleted": fids.len(),
        "affected_libraries": affected_names
    }))
    .into_response()
}

async fn clear_quark_cache(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    state.quark.clear_cache().await;
    Json(json!({ "ok": true })).into_response()
}

async fn list_libraries(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries ORDER BY created_at ASC")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    let mut out: Vec<Value> = Vec::with_capacity(libs.len());
    for l in &libs {
        let tag = crate::api::images::library_image_tag(&state, &l.id).await;
        let mut v = serde_json::to_value(l).unwrap_or_else(|_| json!({}));
        if let Some(obj) = v.as_object_mut() {
            obj.insert("image_tag".into(), json!(tag));
        }
        out.push(v);
    }
    Json(json!({ "libraries": out })).into_response()
}

#[derive(Deserialize)]
struct CreateLibraryReq {
    name: String,
    collection_type: Option<String>,
    quark_fid: String,
    quark_path: Option<String>,
}

async fn create_library(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<CreateLibraryReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let name = req.name.trim();
    if name.is_empty() || req.quark_fid.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "name and quark_fid are required" })),
        )
            .into_response();
    }
    let ctype = match req.collection_type.as_deref() {
        Some("movies") => "movies",
        Some("tvshows") => "tvshows",
        _ => "mixed",
    };
    let id = new_id();
    let now = now_unix();
    let qpath = req.quark_path.unwrap_or_else(|| "/".to_string());
    if let Err(e) = sqlx::query(
        "INSERT INTO libraries (id, name, collection_type, quark_fid, quark_path, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(ctype)
    .bind(req.quark_fid.trim())
    .bind(&qpath)
    .bind(now)
    .bind(now)
    .execute(&state.db)
    .await
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }

    let lib: Option<LibraryRow> = sqlx::query_as("SELECT * FROM libraries WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    state
        .push_log("info", "admin", format!("Created library '{name}' ({ctype})"))
        .await;
    Json(json!({ "library": lib })).into_response()
}

#[derive(Deserialize)]
struct UpdateLibraryReq {
    name: Option<String>,
    collection_type: Option<String>,
    quark_fid: Option<String>,
    quark_path: Option<String>,
}

async fn update_library(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdateLibraryReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let existing: Option<LibraryRow> = sqlx::query_as("SELECT * FROM libraries WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(mut lib) = existing else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(n) = req.name {
        if !n.trim().is_empty() {
            lib.name = n.trim().to_string();
        }
    }
    if let Some(ct) = req.collection_type {
        lib.collection_type = match ct.as_str() {
            "movies" => "movies".to_string(),
            "tvshows" => "tvshows".to_string(),
            _ => "mixed".to_string(),
        };
    }
    if let Some(fid) = req.quark_fid {
        if !fid.trim().is_empty() {
            lib.quark_fid = fid.trim().to_string();
        }
    }
    if let Some(p) = req.quark_path {
        lib.quark_path = p;
    }
    let now = now_unix();
    let _ = sqlx::query(
        "UPDATE libraries SET name=?, collection_type=?, quark_fid=?, quark_path=?, updated_at=? WHERE id=?",
    )
    .bind(&lib.name)
    .bind(&lib.collection_type)
    .bind(&lib.quark_fid)
    .bind(&lib.quark_path)
    .bind(now)
    .bind(&id)
    .execute(&state.db)
    .await;
    Json(json!({ "library": lib })).into_response()
}

async fn delete_library(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let _ = sqlx::query("DELETE FROM libraries WHERE id = ?")
        .bind(&id)
        .execute(&state.db)
        .await;
    state
        .push_log("info", "admin", format!("Deleted library {id}"))
        .await;
    Json(json!({ "ok": true })).into_response()
}

async fn scan_library(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM libraries WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
    if exists == 0 {
        return StatusCode::NOT_FOUND.into_response();
    }
    spawn_sync(state, id, None, None, "manual".to_string());
    Json(json!({ "ok": true, "message": "scan started" })).into_response()
}

/// Jellyfin-compatible POST /Library/Refresh
pub async fn jellyfin_library_refresh(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    for l in libs {
        schedule_debounced_sync(state.clone(), l.id, None, None, "webhook".to_string()).await;
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct MediaUpdatedReq {
    #[serde(default)]
    pub updates: Vec<MediaUpdateItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MediaUpdateItem {
    pub path: Option<String>,
}

/// Jellyfin-compatible POST /Library/Media/Updated
pub async fn jellyfin_media_updated(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<MediaUpdatedReq>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let req = body.map(|b| b.0).unwrap_or_default();
    let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    if req.updates.is_empty() {
        for l in &libs {
            schedule_debounced_sync(state.clone(), l.id.clone(), None, None, "webhook".to_string())
                .await;
        }
    } else {
        for u in req.updates {
            if let Some(p) = u.path.filter(|s| !s.is_empty()) {
                let p_norm = p.trim().to_ascii_lowercase();
                if let Some(lib) = libs.iter().find(|l| {
                    let lp = l.quark_path.trim().to_ascii_lowercase();
                    !lp.is_empty() && lp != "/" && p_norm.starts_with(&lp)
                }) {
                    schedule_debounced_sync(
                        state.clone(),
                        lib.id.clone(),
                        None,
                        Some(p),
                        "webhook".to_string(),
                    )
                    .await;
                }
            }
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn get_streaming_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    let chunk_cache = state.chunk_cache.stats().await;
    Json(json!({
        "proxy_connect_timeout_secs": s.proxy_connect_timeout_secs,
        "proxy_max_concurrent": s.proxy_max_concurrent,
        "proxy_chunk_size_mb": s.proxy_chunk_size_mb,
        "proxy_chunk_concurrency": s.proxy_chunk_concurrency,
        "proxy_cache_size_mb": s.proxy_cache_size_mb,
        "proxy_cache_idle_clear_secs": s.proxy_cache_idle_clear_secs,
        "proxy_rate_limit_mbps": s.proxy_rate_limit_mbps,
        "enable_transcode_sources": s.enable_transcode_sources,
        "enable_audio_transcode": s.enable_audio_transcode,
        "transcode_mode": s.transcode_mode,
        "ffmpeg_max_concurrent": s.ffmpeg_max_concurrent,
        "ffmpeg_max_threads": s.ffmpeg_max_threads,
        "ffmpeg_max_height": s.ffmpeg_max_height,
        "ffmpeg_available": state.ffmpeg_version.is_some(),
        "ffmpeg_version": state.ffmpeg_version,
        "chunk_cache": chunk_cache
    }))
    .into_response()
}

#[derive(Deserialize)]
struct UpdateStreamingReq {
    proxy_connect_timeout_secs: Option<u64>,
    proxy_max_concurrent: Option<usize>,
    proxy_chunk_size_mb: Option<usize>,
    proxy_chunk_concurrency: Option<usize>,
    proxy_cache_size_mb: Option<usize>,
    proxy_cache_idle_clear_secs: Option<u64>,
    proxy_rate_limit_mbps: Option<u64>,
    enable_transcode_sources: Option<bool>,
    enable_audio_transcode: Option<bool>,
    transcode_mode: Option<String>,
    ffmpeg_max_concurrent: Option<usize>,
    ffmpeg_max_threads: Option<usize>,
    ffmpeg_max_height: Option<u32>,
}

async fn update_streaming_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdateStreamingReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mut new_cache_max_mb: Option<usize> = None;
    let mut s = state.settings.write().await;
    if let Some(t) = req.proxy_connect_timeout_secs {
        s.proxy_connect_timeout_secs = t.max(5);
        let _ = settings::set(
            &state.db,
            settings::KEY_PROXY_TIMEOUT,
            &s.proxy_connect_timeout_secs.to_string(),
        )
        .await;
    }
    if let Some(c) = req.proxy_max_concurrent {
        s.proxy_max_concurrent = c.max(1);
        let _ = settings::set(
            &state.db,
            settings::KEY_PROXY_CONCURRENT,
            &s.proxy_max_concurrent.to_string(),
        )
        .await;
        *state.proxy_semaphore.write().await = Arc::new(Semaphore::new(s.proxy_max_concurrent));
    }
    if let Some(sz) = req.proxy_chunk_size_mb {
        s.proxy_chunk_size_mb = sz.clamp(2, 32);
        let _ = settings::set(
            &state.db,
            settings::KEY_PROXY_CHUNK_SIZE_MB,
            &s.proxy_chunk_size_mb.to_string(),
        )
        .await;
    }
    if let Some(cc) = req.proxy_chunk_concurrency {
        s.proxy_chunk_concurrency = cc.clamp(0, 16);
        let _ = settings::set(
            &state.db,
            settings::KEY_PROXY_CHUNK_CONC,
            &s.proxy_chunk_concurrency.to_string(),
        )
        .await;
    }
    if let Some(cm) = req.proxy_cache_size_mb {
        s.proxy_cache_size_mb = cm.clamp(0, 4096);
        let _ = settings::set(
            &state.db,
            settings::KEY_PROXY_CACHE_SIZE_MB,
            &s.proxy_cache_size_mb.to_string(),
        )
        .await;
        new_cache_max_mb = Some(s.proxy_cache_size_mb);
    }
    if let Some(idle) = req.proxy_cache_idle_clear_secs {
        s.proxy_cache_idle_clear_secs = idle.clamp(0, 86400);
        let _ = settings::set(
            &state.db,
            settings::KEY_PROXY_CACHE_IDLE_CLEAR_SECS,
            &s.proxy_cache_idle_clear_secs.to_string(),
        )
        .await;
    }
    if let Some(rl) = req.proxy_rate_limit_mbps {
        s.proxy_rate_limit_mbps = rl.clamp(0, 500);
        let _ = settings::set(
            &state.db,
            settings::KEY_PROXY_RATE_LIMIT_MBPS,
            &s.proxy_rate_limit_mbps.to_string(),
        )
        .await;
    }
    if let Some(tc) = req.enable_transcode_sources {
        s.enable_transcode_sources = tc;
        let _ = settings::set(
            &state.db,
            settings::KEY_ENABLE_TRANSCODE_SOURCES,
            if tc { "1" } else { "0" },
        )
        .await;
    }
    if let Some(ac) = req.enable_audio_transcode {
        s.enable_audio_transcode = ac;
        let _ = settings::set(
            &state.db,
            settings::KEY_ENABLE_AUDIO_TRANSCODE,
            if ac { "1" } else { "0" },
        )
        .await;
    }
    if let Some(mode) = req.transcode_mode.as_deref() {
        if matches!(mode, "hybrid" | "quark_only" | "local_only" | "off") {
            s.transcode_mode = mode.to_string();
            let _ = settings::set(&state.db, settings::KEY_TRANSCODE_MODE, mode).await;
        }
    }
    if let Some(mc) = req.ffmpeg_max_concurrent {
        s.ffmpeg_max_concurrent = mc.clamp(1, 4);
        let _ = settings::set(
            &state.db,
            settings::KEY_FFMPEG_MAX_CONCURRENT,
            &s.ffmpeg_max_concurrent.to_string(),
        )
        .await;
        state.hls_manager.set_max_concurrent(s.ffmpeg_max_concurrent);
    }
    if let Some(mt) = req.ffmpeg_max_threads {
        s.ffmpeg_max_threads = mt.clamp(1, 16);
        let _ = settings::set(
            &state.db,
            settings::KEY_FFMPEG_MAX_THREADS,
            &s.ffmpeg_max_threads.to_string(),
        )
        .await;
    }
    if let Some(mh) = req.ffmpeg_max_height {
        s.ffmpeg_max_height = mh.clamp(360, 2160);
        let _ = settings::set(
            &state.db,
            settings::KEY_FFMPEG_MAX_HEIGHT,
            &s.ffmpeg_max_height.to_string(),
        )
        .await;
    }
    drop(s);
    if let Some(mb) = new_cache_max_mb {
        state.chunk_cache.set_max_bytes(mb * 1024 * 1024).await;
    }
    state
        .push_log("info", "admin", "Updated proxy streaming configuration")
        .await;
    Json(json!({ "ok": true })).into_response()
}

async fn get_stream_item_info(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let real_id = item_id
        .split_once("__tc_")
        .map(|(id, _)| id)
        .or_else(|| item_id.strip_suffix("__aac"))
        .unwrap_or(&item_id);
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(real_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let ext_subs: Vec<crate::db::models::MediaSubtitleRow> =
        sqlx::query_as("SELECT * FROM media_subtitles WHERE item_id = ? ORDER BY stream_index ASC")
            .bind(&item.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    let force = query
        .get("refresh")
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));
    let (streams, probed_at, probe_error) =
        match crate::streaming::probe::probe_and_cache(&state, &item.id, force).await {
            Ok((ps, ts)) => (ps, Some(ts), None),
            Err(e) => {
                let cached = crate::streaming::probe::load_cached_probe(&state.db, &item.id).await;
                match cached {
                    Some((ps, ts)) => (ps, Some(ts), Some(e.to_string())),
                    None => (Vec::new(), None, Some(e.to_string())),
                }
            }
        };
    let default_audio_index = crate::streaming::probe::preferred_audio_stream_index(&streams);
    Json(json!({
        "item": {
            "id": item.id,
            "name": item.name,
            "virtual_path": item.virtual_path,
            "container": item.container,
            "file_size": item.file_size,
            "duration_ms": item.duration_ms,
            "video_width": item.video_width,
            "video_height": item.video_height
        },
        "streams": streams,
        "external_subtitles": ext_subs,
        "default_audio_index": default_audio_index,
        "probed_at": probed_at,
        "probe_error": probe_error,
        "ffprobe_available": state.ffmpeg_version.is_some()
    }))
    .into_response()
}

async fn clear_chunk_cache(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    state.chunk_cache.clear().await;
    state
        .push_log("info", "admin", "Cleared streaming chunk cache")
        .await;
    Json(json!({ "ok": true, "chunk_cache": state.chunk_cache.stats().await })).into_response()
}

async fn list_active_streams(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mut list: Vec<_> = state
        .active_streams
        .read()
        .await
        .values()
        .map(|(info, _)| info.clone())
        .collect();
    for info in &mut list {
        let (cached_bytes, cached_ranges) = state.chunk_cache.cached_ranges_for_fid(&info.fid).await;
        info.cached_bytes = cached_bytes;
        info.cached_ranges = cached_ranges;
    }
    let chunk_cache = state.chunk_cache.stats().await;
    Json(json!({ "streams": list, "chunk_cache": chunk_cache })).into_response()
}

async fn kill_active_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    if let Some(hls_key) = id.strip_prefix("local_hls:") {
        state.hls_manager.stop_session(&state, hls_key).await;
    } else if let Some((_, handle)) = state.active_streams.write().await.remove(&id) {
        if let Some(h) = handle {
            h.abort();
        }
    }
    Json(json!({ "ok": true })).into_response()
}

async fn get_sync_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    Json(json!({
        "scan_interval_secs": s.scan_interval_secs
    }))
    .into_response()
}

#[derive(Deserialize)]
struct UpdateSyncConfigReq {
    scan_interval_secs: Option<u64>,
}

async fn update_sync_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdateSyncConfigReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mut s = state.settings.write().await;
    if let Some(v) = req.scan_interval_secs {
        s.scan_interval_secs = v;
        let _ = settings::set(&state.db, settings::KEY_SCAN_INTERVAL, &v.to_string()).await;
    }
    Json(json!({ "ok": true })).into_response()
}

async fn get_metadata_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    Json(json!({
        "tmdb_configured": !s.tmdb_api_key.trim().is_empty(),
        "tmdb_masked": mask_secret(&s.tmdb_api_key),
        "tmdb_api_key": s.tmdb_api_key,
        "tmdb_base_url": s.tmdb_base_url
    }))
    .into_response()
}

#[derive(Deserialize)]
struct UpdateMetadataConfigReq {
    tmdb_api_key: Option<String>,
    tmdb_base_url: Option<String>,
}

async fn update_metadata_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdateMetadataConfigReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mut s = state.settings.write().await;
    if let Some(k) = req.tmdb_api_key {
        let t = k.trim().to_string();
        if !t.is_empty() {
            s.tmdb_api_key = t.clone();
            let _ = settings::set(&state.db, settings::KEY_TMDB_API_KEY, &t).await;
        }
    }
    if let Some(u) = req.tmdb_base_url {
        if !u.trim().is_empty() {
            s.tmdb_base_url = u.trim().to_string();
            let _ = settings::set(&state.db, settings::KEY_TMDB_BASE_URL, &s.tmdb_base_url).await;
        }
    }
    drop(s);
    // Reset previously-done unscraped items? Only on demand; notify worker for pending items
    state.scrape_notify.notify_one();
    Json(json!({ "ok": true })).into_response()
}

async fn metadata_search(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let q = query.get("q").map(|s| s.as_str()).unwrap_or("");
    let mt = query.get("type").map(|s| s.as_str()).unwrap_or("tv");
    let year = query.get("year").and_then(|s| s.parse::<i64>().ok());
    let s = state.settings_snapshot().await;
    if s.tmdb_api_key.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "TMDB API key not configured" })),
        )
            .into_response();
    }
    match search_tmdb(&state, mt, q, year, &s.tmdb_api_key, &s.tmdb_base_url).await {
        Ok(results) => Json(json!({ "results": results })).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn clear_image_cache(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    if let Ok(mut rd) = tokio::fs::read_dir(&state.images_dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
    Json(json!({ "ok": true })).into_response()
}

async fn metadata_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let lib_id = query
        .get("library_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let item_type = query
        .get("type")
        .map(|s| s.trim())
        .filter(|s| matches!(*s, "Series" | "Movie"));

    let mut base_where = String::from("WHERE item_type IN ('Series', 'Movie')");
    if lib_id.is_some() {
        base_where.push_str(" AND library_id = ?");
    }
    if item_type.is_some() {
        base_where.push_str(" AND item_type = ?");
    }

    let count_with = |extra: &str| {
        let db = state.db.clone();
        let sql = if extra.is_empty() {
            format!("SELECT COUNT(*) FROM media_items {base_where}")
        } else {
            format!("SELECT COUNT(*) FROM media_items {base_where} AND {extra}")
        };
        let lib_owned = lib_id.map(str::to_string);
        let type_owned = item_type.map(str::to_string);
        async move {
            let mut q = sqlx::query_scalar::<_, i64>(&sql);
            if let Some(l) = lib_owned {
                q = q.bind(l);
            }
            if let Some(t) = type_owned {
                q = q.bind(t);
            }
            q.fetch_one(&db).await.unwrap_or(0)
        }
    };

    let total = count_with("").await;
    let matched = count_with("tmdb_id IS NOT NULL AND tmdb_id != ''").await;
    let pending = count_with("scrape_status = 'pending'").await;
    let failed = count_with("scrape_status = 'failed'").await;
    let locked = count_with("metadata_locked = 1").await;
    Json(json!({
        "total": total,
        "matched": matched,
        "unmatched": total - matched,
        "pending": pending,
        "failed": failed,
        "locked": locked
    }))
    .into_response()
}

async fn scrape_all_metadata(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    if s.tmdb_api_key.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "请先配置 TMDB API Key" })),
        )
            .into_response();
    }
    let res = sqlx::query(
        "UPDATE media_items SET scrape_status = 'pending', updated_at = ?
         WHERE item_type IN ('Series', 'Movie') AND metadata_locked = 0
           AND (tmdb_id IS NULL OR tmdb_id = '' OR scrape_status = 'failed')",
    )
    .bind(now_unix())
    .execute(&state.db)
    .await;
    let queued = res.map(|r| r.rows_affected()).unwrap_or(0);
    state.scrape_notify.notify_one();
    Json(json!({ "ok": true, "queued": queued })).into_response()
}

async fn admin_list_items(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let q = query.get("q").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let lib_id = query.get("library_id").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let item_type = query.get("type").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let status = query.get("status").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    let mut qb = sqlx::QueryBuilder::new(
        "SELECT * FROM media_items WHERE item_type IN ('Series', 'Movie')",
    );
    if let Some(ref term) = q {
        let pat = format!("%{term}%");
        qb.push(" AND (name LIKE ")
            .push_bind(pat.clone())
            .push(" OR original_title LIKE ")
            .push_bind(pat.clone())
            .push(" OR virtual_path LIKE ")
            .push_bind(pat)
            .push(")");
    }
    if let Some(ref lid) = lib_id {
        qb.push(" AND library_id = ").push_bind(lid);
    }
    if let Some(ref it) = item_type {
        qb.push(" AND item_type = ").push_bind(it);
    }
    if let Some(ref st) = status {
        match st.as_str() {
            "unmatched" => {
                qb.push(" AND (tmdb_id IS NULL OR tmdb_id = '')");
            }
            "matched" => {
                qb.push(" AND tmdb_id IS NOT NULL AND tmdb_id != ''");
            }
            "locked" => {
                qb.push(" AND metadata_locked = 1");
            }
            _ => {
                qb.push(" AND scrape_status = ").push_bind(st);
            }
        }
    }
    qb.push(" ORDER BY updated_at DESC LIMIT 200");

    let rows: Vec<MediaItemRow> = qb
        .build_query_as()
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

    let libs: HashMap<String, String> = sqlx::query_as::<_, (String, String)>("SELECT id, name FROM libraries")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let ep_count: i64 = if r.item_type == "Series" {
            sqlx::query_scalar("SELECT COUNT(*) FROM media_items WHERE series_id = ? AND item_type = 'Episode'")
                .bind(&r.id)
                .fetch_one(&state.db)
                .await
                .unwrap_or(0)
        } else {
            0
        };
        let seasons: Vec<i64> = if r.item_type == "Series" {
            sqlx::query_scalar("SELECT DISTINCT COALESCE(season_number, 1) FROM media_items WHERE series_id = ? AND item_type = 'Episode' ORDER BY 1 ASC")
                .bind(&r.id)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default()
        } else {
            vec![]
        };
        let mut val = serde_json::to_value(&r).unwrap_or(Value::Null);
        if let Some(obj) = val.as_object_mut() {
            obj.insert("episode_count".into(), json!(ep_count));
            obj.insert("seasons".into(), json!(seasons));
            obj.insert("library_name".into(), json!(libs.get(&r.library_id).cloned().unwrap_or_default()));
            obj.insert("has_poster".into(), json!(r.poster_source.is_some()));
        }
        out.push(val);
    }
    Json(json!({ "items": out })).into_response()
}

#[derive(Deserialize)]
struct PatchItemReq {
    name: Option<String>,
    year: Option<i64>,
    overview: Option<String>,
    metadata_locked: Option<bool>,
}

async fn admin_patch_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<PatchItemReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let existing: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(mut item) = existing else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(n) = req.name.filter(|s| !s.trim().is_empty()) {
        item.name = n.trim().to_string();
    }
    if req.year.is_some() {
        item.year = req.year;
    }
    if req.overview.is_some() {
        item.overview = req.overview;
    }
    if let Some(l) = req.metadata_locked {
        item.metadata_locked = if l { 1 } else { 0 };
        item.scrape_status = if l { "locked".to_string() } else { "done".to_string() };
    }
    let _ = sqlx::query(
        "UPDATE media_items SET name=?, year=?, overview=?, metadata_locked=?, scrape_status=?, updated_at=? WHERE id=?",
    )
    .bind(&item.name)
    .bind(item.year)
    .bind(&item.overview)
    .bind(item.metadata_locked)
    .bind(&item.scrape_status)
    .bind(now_unix())
    .bind(&id)
    .execute(&state.db)
    .await;
    Json(json!({ "ok": true, "item": item })).into_response()
}

async fn admin_rescrape_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let now = now_unix();
    let _ = sqlx::query(
        "UPDATE media_items SET metadata_locked = 0, scrape_status = 'pending', updated_at = ? WHERE id = ?",
    )
    .bind(now)
    .bind(&id)
    .execute(&state.db)
    .await;
    state.scrape_notify.notify_one();
    Json(json!({ "ok": true })).into_response()
}

async fn admin_clear_item_metadata(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let now = now_unix();
    // Restore original clean title & year from virtual_path folder/file name
    let last_seg = item
        .virtual_path
        .trim_matches('/')
        .split('/')
        .next_back()
        .filter(|s| !s.is_empty())
        .unwrap_or(&item.name);
    let raw_for_title = if item.item_type == "Movie" {
        crate::util::file_stem(last_seg)
    } else {
        last_seg
    };
    let (clean_name, clean_year, _, _) = crate::library::parser::clean_title(raw_for_title);

    let _ = sqlx::query(
        "UPDATE media_items SET
            name = ?, sort_name = ?, original_title = NULL, overview = NULL,
            year = ?, premiere_date = NULL, tmdb_id = NULL, imdb_id = NULL,
            poster_source = NULL, backdrop_source = NULL,
            metadata_locked = 0, scrape_status = 'unmatched', updated_at = ?
         WHERE id = ?",
    )
    .bind(&clean_name)
    .bind(&clean_name)
    .bind(clean_year)
    .bind(now)
    .bind(&id)
    .execute(&state.db)
    .await;

    let _ = tokio::fs::remove_file(state.images_dir.join(format!("{id}_primary.img"))).await;
    let _ = tokio::fs::remove_file(state.images_dir.join(format!("{id}_backdrop.img"))).await;

    // For Series, also clear bound metadata & stills on all child episodes and seasons
    if item.item_type == "Series" {
        let ep_ids: Vec<(String, Option<i64>, String)> = sqlx::query_as(
            "SELECT id, episode_number, virtual_path FROM media_items WHERE series_id = ? AND item_type = 'Episode'",
        )
        .bind(&id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        for (eid, ep_num, vpath) in ep_ids {
            let fallback_name = match ep_num {
                Some(n) => format!("第 {n} 集"),
                None => crate::util::file_stem(vpath.rsplit('/').next().unwrap_or(&vpath)).to_string(),
            };
            let _ = sqlx::query(
                "UPDATE media_items SET
                    name = ?, overview = NULL, premiere_date = NULL,
                    poster_source = NULL, metadata_locked = 0, scrape_status = 'unmatched', updated_at = ?
                 WHERE id = ?",
            )
            .bind(&fallback_name)
            .bind(now)
            .bind(&eid)
            .execute(&state.db)
            .await;
            let _ = tokio::fs::remove_file(state.images_dir.join(format!("{eid}_primary.img"))).await;
        }
        let _ = sqlx::query(
            "UPDATE media_items SET poster_source = NULL, updated_at = ? WHERE series_id = ? AND item_type = 'Season'",
        )
        .bind(now)
        .bind(&id)
        .execute(&state.db)
        .await;
    }

    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct BindItemReq {
    tmdb_id: String,
    media_type: Option<String>,
    lock: Option<bool>,
    season_override: Option<i64>,
}

async fn admin_bind_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<BindItemReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mt = req.media_type.as_deref().unwrap_or("tv");
    let tid = start_task(
        &state,
        "scrape",
        format!("手动绑定 TMDB #{}", req.tmdb_id.trim()),
        "manual",
        1,
    )
    .await;
    match bind_tmdb(
        &state,
        &id,
        mt,
        req.tmdb_id.trim(),
        req.lock.unwrap_or(true),
        req.season_override,
        Some(&tid),
    )
    .await
    {
        Ok(()) => {
            let _ = tokio::fs::remove_file(state.images_dir.join(format!("{id}_primary.img"))).await;
            let _ = tokio::fs::remove_file(state.images_dir.join(format!("{id}_backdrop.img"))).await;
            finish_task(&state, &tid, "绑定完成").await;
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => {
            crate::tasks::fail_task(&state, &tid, e.to_string()).await;
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

#[derive(Deserialize)]
struct RemapSeasonReq {
    from_season: Option<i64>,
    to_season: i64,
}

async fn admin_remap_season(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<RemapSeasonReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let tid = start_task(
        &state,
        "scrape",
        format!("重映射季号 → 第 {} 季", req.to_season),
        "manual",
        1,
    )
    .await;
    match remap_series_season(&state, &id, req.from_season, req.to_season, Some(&tid)).await {
        Ok(moved) => {
            // If series already has tmdb_id, re-sync episode metadata for the new season
            let tmdb: Option<(Option<String>, i64)> = sqlx::query_as(
                "SELECT tmdb_id, metadata_locked FROM media_items WHERE id = ?",
            )
            .bind(&id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
            if let Some((Some(tmdb_id), locked)) = tmdb {
                if !tmdb_id.is_empty() {
                    let _ = bind_tmdb(&state, &id, "tv", &tmdb_id, locked != 0, None, Some(&tid)).await;
                }
            }
            finish_task(&state, &tid, format!("已移动 {moved} 集至第 {} 季", req.to_season)).await;
            Json(json!({ "ok": true, "moved": moved })).into_response()
        }
        Err(e) => {
            crate::tasks::fail_task(&state, &tid, e.to_string()).await;
            (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response()
        }
    }
}

async fn metadata_tv_seasons(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(tmdb_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    match fetch_tv_seasons(&state, &tmdb_id).await {
        Ok(seasons) => Json(json!({ "seasons": seasons })).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn metadata_tv_season_episodes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((tmdb_id, season_number)): Path<(String, i64)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    match fetch_tv_season_episodes(&state, &tmdb_id, season_number).await {
        Ok(episodes) => Json(json!({ "episodes": episodes })).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct PatchEpisodeReq {
    season_number: Option<i64>,
    episode_number: Option<i64>,
    episode_end_number: Option<i64>,
    name: Option<String>,
    overview: Option<String>,
    premiere_date: Option<String>,
    still_path: Option<String>,
    metadata_locked: Option<bool>,
}

async fn admin_patch_episode(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<PatchEpisodeReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let existing: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(mut ep) = existing else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let now = now_unix();

    let new_season = req.season_number.or(ep.season_number).unwrap_or(1);
    let new_ep_num = req.episode_number.or(ep.episode_number);

    // If season_number changed and episode belongs to a series, ensure Season container exists
    if let Some(ref series_id) = ep.series_id {
        if ep.season_number != Some(new_season) || ep.season_id.is_none() {
            let s_id = crate::util::stable_uuid("qtj", &format!("season:{series_id}:{new_season}"));
            let s_name = if new_season == 0 {
                "特别篇".to_string()
            } else {
                format!("第 {new_season} 季")
            };
            let _ = sqlx::query(
                "INSERT INTO media_items (
                    id, library_id, parent_id, series_id, item_type, name, sort_name,
                    season_number, virtual_path, scrape_status, scan_generation, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, 'Season', ?, ?, ?, ?, 'done', ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET updated_at = excluded.updated_at",
            )
            .bind(&s_id)
            .bind(&ep.library_id)
            .bind(series_id)
            .bind(series_id)
            .bind(&s_name)
            .bind(format!("{new_season:04}"))
            .bind(new_season)
            .bind(format!("/Season {new_season:02}"))
            .bind(ep.scan_generation)
            .bind(now)
            .bind(now)
            .execute(&state.db)
            .await;
            ep.season_id = Some(s_id.clone());
            ep.parent_id = Some(s_id);
        }
    }

    ep.season_number = Some(new_season);
    ep.episode_number = new_ep_num;
    if req.episode_end_number.is_some() {
        ep.episode_end_number = req.episode_end_number.filter(|&v| v > 0);
    }
    if let Some(n) = req.name.filter(|s| !s.trim().is_empty()) {
        ep.name = n.trim().to_string();
    }
    if let Some(ov) = req.overview {
        ep.overview = if ov.trim().is_empty() { None } else { Some(ov) };
    }
    if let Some(pd) = req.premiere_date {
        ep.premiere_date = if pd.trim().is_empty() { None } else { Some(pd.trim().to_string()) };
    }
    if let Some(sp) = req.still_path.filter(|s| !s.trim().is_empty()) {
        let src = if sp.starts_with("tmdb:") || sp.starts_with("quark:") {
            sp
        } else {
            format!("tmdb:{sp}")
        };
        ep.poster_source = Some(src);
        let _ = tokio::fs::remove_file(state.images_dir.join(format!("{id}_primary.img"))).await;
    }
    if let Some(l) = req.metadata_locked {
        ep.metadata_locked = if l { 1 } else { 0 };
        ep.scrape_status = if l { "locked".to_string() } else { "done".to_string() };
    }
    ep.sort_name = format!("S{:02}E{:04}", new_season, new_ep_num.unwrap_or(9999));

    let _ = sqlx::query(
        "UPDATE media_items SET
            parent_id=?, season_id=?, season_number=?, episode_number=?, episode_end_number=?,
            name=?, sort_name=?, overview=?, premiere_date=?, poster_source=?,
            metadata_locked=?, scrape_status=?, updated_at=?
         WHERE id=?",
    )
    .bind(&ep.parent_id)
    .bind(&ep.season_id)
    .bind(ep.season_number)
    .bind(ep.episode_number)
    .bind(ep.episode_end_number)
    .bind(&ep.name)
    .bind(&ep.sort_name)
    .bind(&ep.overview)
    .bind(&ep.premiere_date)
    .bind(&ep.poster_source)
    .bind(ep.metadata_locked)
    .bind(&ep.scrape_status)
    .bind(now)
    .bind(&id)
    .execute(&state.db)
    .await;

    // Prune empty seasons
    if let Some(ref series_id) = ep.series_id {
        let _ = sqlx::query(
            "DELETE FROM media_items WHERE series_id = ? AND item_type = 'Season'
             AND NOT EXISTS (SELECT 1 FROM media_items c WHERE c.season_id = media_items.id AND c.item_type = 'Episode')",
        )
        .bind(series_id)
        .execute(&state.db)
        .await;
    }

    Json(json!({ "ok": true, "episode": ep })).into_response()
}

#[derive(Deserialize)]
struct OffsetEpisodesReq {
    season_number: i64,
    delta: i64,
}

async fn admin_offset_episodes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(series_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<OffsetEpisodesReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    if req.delta == 0 {
        return Json(json!({ "ok": true, "updated": 0 })).into_response();
    }
    let now = now_unix();
    let res = sqlx::query(
        "UPDATE media_items SET
            episode_number = MAX(0, episode_number + ?),
            episode_end_number = CASE WHEN episode_end_number IS NOT NULL THEN MAX(0, episode_end_number + ?) ELSE NULL END,
            sort_name = printf('S%02dE%04d', COALESCE(season_number, 1), MAX(0, episode_number + ?)),
            updated_at = ?
         WHERE series_id = ? AND item_type = 'Episode' AND COALESCE(season_number, 1) = ? AND episode_number IS NOT NULL",
    )
    .bind(req.delta)
    .bind(req.delta)
    .bind(req.delta)
    .bind(now)
    .bind(&series_id)
    .bind(req.season_number)
    .execute(&state.db)
    .await;

    let updated = res.map(|r| r.rows_affected()).unwrap_or(0);
    // Re-sync TMDB episode metadata for this season if series has tmdb_id
    let tmdb: Option<(Option<String>, i64)> =
        sqlx::query_as("SELECT tmdb_id, metadata_locked FROM media_items WHERE id = ?")
            .bind(&series_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    if let Some((Some(tmdb_id), locked)) = tmdb {
        if !tmdb_id.is_empty() {
            let tid = start_task(
                &state,
                "scrape",
                format!("批量偏移第 {} 季集号 ({:+}) 并同步", req.season_number, req.delta),
                "manual",
                1,
            )
            .await;
            let _ = bind_tmdb(&state, &series_id, "tv", &tmdb_id, locked != 0, None, Some(&tid)).await;
            finish_task(&state, &tid, format!("已更新 {updated} 集")).await;
        }
    }
    Json(json!({ "ok": true, "updated": updated })).into_response()
}

async fn list_bg_tasks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let ttype = query.get("type").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let status = query.get("status").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let mut qb = sqlx::QueryBuilder::new("SELECT * FROM bg_tasks WHERE 1=1");
    if let Some(ref t) = ttype {
        qb.push(" AND task_type = ").push_bind(t);
    }
    if let Some(ref s) = status {
        qb.push(" AND status = ").push_bind(s);
    }
    qb.push(" ORDER BY created_at DESC LIMIT 100");
    let tasks: Vec<BgTaskRow> = qb.build_query_as().fetch_all(&state.db).await.unwrap_or_default();
    let running: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bg_tasks WHERE status = 'running'")
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
    Json(json!({ "tasks": tasks, "running": running })).into_response()
}

async fn get_bg_task_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let after_id: i64 = query.get("after_id").and_then(|s| s.parse().ok()).unwrap_or(0);
    let logs: Vec<TaskLogRow> = sqlx::query_as(
        "SELECT * FROM task_logs WHERE task_id = ? AND id > ? ORDER BY id ASC LIMIT 500",
    )
    .bind(&id)
    .bind(after_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    Json(json!({ "logs": logs })).into_response()
}

async fn cancel_bg_task(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    cancel_task(&state, &id).await;
    Json(json!({ "ok": true })).into_response()
}

async fn clear_bg_tasks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let _ = sqlx::query("DELETE FROM bg_tasks WHERE status IN ('done', 'failed', 'cancelled')")
        .execute(&state.db)
        .await;
    Json(json!({ "ok": true })).into_response()
}

async fn admin_item_detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let seasons: Vec<MediaItemRow> = if item.item_type == "Series" {
        sqlx::query_as(
            "SELECT * FROM media_items WHERE series_id = ? AND item_type = 'Season'
             ORDER BY COALESCE(season_number, 0) ASC",
        )
        .bind(&id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    } else {
        vec![]
    };

    let episodes: Vec<MediaItemRow> = if item.item_type == "Series" {
        sqlx::query_as(
            "SELECT * FROM media_items WHERE series_id = ? AND item_type = 'Episode'
             ORDER BY COALESCE(season_number, 0) ASC, COALESCE(episode_number, 9999) ASC, sort_name ASC",
        )
        .bind(&id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    } else {
        vec![]
    };

    let mut ep_values = Vec::with_capacity(episodes.len());
    for ep in episodes {
        let subs: Vec<crate::db::models::MediaSubtitleRow> = sqlx::query_as(
            "SELECT * FROM media_subtitles WHERE item_id = ? ORDER BY stream_index ASC",
        )
        .bind(&ep.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        let mut v = serde_json::to_value(&ep).unwrap_or(Value::Null);
        if let Some(obj) = v.as_object_mut() {
            obj.insert("subtitles".into(), json!(subs));
            obj.insert("has_poster".into(), json!(ep.poster_source.is_some()));
        }
        ep_values.push(v);
    }

    let item_subs: Vec<crate::db::models::MediaSubtitleRow> = sqlx::query_as(
        "SELECT * FROM media_subtitles WHERE item_id = ? ORDER BY stream_index ASC",
    )
    .bind(&id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let mut item_val = serde_json::to_value(&item).unwrap_or(Value::Null);
    if let Some(obj) = item_val.as_object_mut() {
        obj.insert("has_poster".into(), json!(item.poster_source.is_some()));
        obj.insert("has_backdrop".into(), json!(item.backdrop_source.is_some()));
        obj.insert("subtitles".into(), json!(item_subs));
    }

    Json(json!({
        "item": item_val,
        "seasons": seasons,
        "episodes": ep_values
    }))
    .into_response()
}

async fn get_subtitles_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    Json(json!({
        "api_key_configured": !s.opensubtitles_api_key.trim().is_empty(),
        "api_key_masked": mask_secret(&s.opensubtitles_api_key),
        "api_key": s.opensubtitles_api_key,
        "username": s.opensubtitles_username,
        "password_configured": !s.opensubtitles_password.trim().is_empty(),
        "languages": s.opensubtitles_languages
    }))
    .into_response()
}

#[derive(Deserialize)]
struct UpdateSubtitlesConfigReq {
    api_key: Option<String>,
    username: Option<String>,
    password: Option<String>,
    languages: Option<String>,
}

async fn update_subtitles_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdateSubtitlesConfigReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let mut s = state.settings.write().await;
    if let Some(k) = req.api_key.filter(|x| !x.trim().is_empty()) {
        s.opensubtitles_api_key = k.trim().to_string();
        let _ = settings::set(&state.db, settings::KEY_OS_API_KEY, &s.opensubtitles_api_key).await;
    }
    if let Some(u) = req.username {
        s.opensubtitles_username = u.trim().to_string();
        let _ = settings::set(&state.db, settings::KEY_OS_USERNAME, &s.opensubtitles_username).await;
    }
    if let Some(p) = req.password.filter(|x| !x.trim().is_empty()) {
        s.opensubtitles_password = p.trim().to_string();
        let _ = settings::set(&state.db, settings::KEY_OS_PASSWORD, &s.opensubtitles_password).await;
    }
    if let Some(l) = req.languages.filter(|x| !x.trim().is_empty()) {
        s.opensubtitles_languages = l.trim().to_string();
        let _ = settings::set(&state.db, settings::KEY_OS_LANGUAGES, &s.opensubtitles_languages).await;
    }
    drop(s);
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize, Default)]
struct FetchAllSubtitlesReq {
    library_id: Option<String>,
}

async fn fetch_all_subtitles(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<FetchAllSubtitlesReq>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    if s.opensubtitles_api_key.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "请先在「设置」中配置 OpenSubtitles API Key" })),
        )
            .into_response();
    }
    let lib_id = body.and_then(|b| b.0.library_id).filter(|x| !x.trim().is_empty());
    let lib_name = if let Some(ref lid) = lib_id {
        sqlx::query_scalar::<_, String>("SELECT name FROM libraries WHERE id = ?")
            .bind(lid)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None)
    } else {
        None
    };
    let count: i64 = match lib_id.as_deref() {
        Some(lid) => sqlx::query_scalar(
            "SELECT COUNT(*) FROM media_items WHERE library_id = ? AND item_type IN ('Episode','Movie') AND quark_fid IS NOT NULL",
        )
        .bind(lid)
        .fetch_one(&state.db)
        .await
        .unwrap_or(0),
        None => sqlx::query_scalar(
            "SELECT COUNT(*) FROM media_items WHERE item_type IN ('Episode','Movie') AND quark_fid IS NOT NULL",
        )
        .fetch_one(&state.db)
        .await
        .unwrap_or(0),
    };
    if count == 0 {
        return Json(json!({ "ok": true, "queued": 0, "message": "没有可拉取字幕的媒体条目" })).into_response();
    }
    crate::library::subtitles::spawn_fetch_all_subtitles(
        state,
        lib_id,
        lib_name,
        "manual".to_string(),
    );
    Json(json!({ "ok": true, "queued": count })).into_response()
}

async fn get_network_metrics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    use std::sync::atomic::Ordering;
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let range_str = query.get("range").map(|s| s.as_str()).unwrap_or("1h");
    let window_secs: i64 = match range_str {
        "15m" => 15 * 60,
        "6h" => 6 * 3600,
        "24h" => 24 * 3600,
        _ => 3600,
    };
    let cutoff = now_unix() - window_secs;

    let raw: Vec<crate::state::NetSample> = {
        let hist = state.net_history.read().await;
        hist.iter().copied().filter(|s| s.ts >= cutoff).collect()
    };

    let current = raw.last().copied().unwrap_or(crate::state::NetSample {
        ts: now_unix(),
        rx_bps: 0,
        tx_bps: 0,
    });
    let mut peak_rx = 0u64;
    let mut peak_tx = 0u64;
    for s in &raw {
        peak_rx = peak_rx.max(s.rx_bps);
        peak_tx = peak_tx.max(s.tx_bps);
    }

    // Downsample to at most 180 points for smooth SVG rendering
    const MAX_POINTS: usize = 180;
    let points = if raw.len() <= MAX_POINTS {
        raw
    } else {
        let step = (raw.len() as f64) / (MAX_POINTS as f64);
        let mut out = Vec::with_capacity(MAX_POINTS);
        for i in 0..MAX_POINTS {
            let a = (i as f64 * step) as usize;
            let b = (((i + 1) as f64 * step).ceil() as usize).min(raw.len());
            if a >= b {
                continue;
            }
            let slice = &raw[a..b];
            let n = slice.len() as u64;
            let rx_sum: u64 = slice.iter().map(|s| s.rx_bps).sum();
            let tx_sum: u64 = slice.iter().map(|s| s.tx_bps).sum();
            let ts = slice[slice.len() / 2].ts;
            out.push(crate::state::NetSample {
                ts,
                rx_bps: rx_sum / n,
                tx_bps: tx_sum / n,
            });
        }
        out
    };

    Json(json!({
        "range": range_str,
        "points": points,
        "current": current,
        "peak": { "rx_bps": peak_rx, "tx_bps": peak_tx },
        "totals": {
            "rx_bytes": state.quark_rx_bytes.load(Ordering::Relaxed),
            "tx_bytes": state.proxy_tx_bytes.load(Ordering::Relaxed)
        }
    }))
    .into_response()
}

async fn search_item_subtitles(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let q = query.get("q").map(|s| s.as_str());
    let langs = query.get("languages").map(|s| s.as_str());
    match crate::library::subtitles::search_for_item(&state, &item, q, langs).await {
        Ok(results) => Json(json!({ "results": results })).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct DownloadSubtitleReq {
    file_id: i64,
    language: Option<String>,
    file_name: Option<String>,
}

async fn download_item_subtitle(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<DownloadSubtitleReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let lang = req.language.as_deref().unwrap_or("und");
    let fname = req.file_name.as_deref().unwrap_or("subtitle.srt");
    match crate::library::subtitles::download_and_attach(&state, &id, req.file_id, lang, fname).await {
        Ok((sub_id, remaining)) => Json(json!({ "ok": true, "id": sub_id, "remaining": remaining })).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn auto_fetch_item_subtitles(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let s = state.settings_snapshot().await;
    if s.opensubtitles_api_key.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "请先配置 OpenSubtitles API Key" })),
        )
            .into_response();
    }
    crate::library::subtitles::spawn_auto_fetch_for_item(state, id, "manual".to_string());
    Json(json!({ "ok": true, "message": "已启动后台字幕拉取任务" })).into_response()
}

async fn delete_subtitle(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(sub_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let row: Option<(String,)> =
        sqlx::query_as("SELECT quark_fid FROM media_subtitles WHERE id = ?")
            .bind(&sub_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    if let Some((fid,)) = row {
        if let Some(local_name) = fid.strip_prefix("local:") {
            let _ = tokio::fs::remove_file(state.subtitles_dir.join(local_name)).await;
        }
    }
    let _ = sqlx::query("DELETE FROM media_subtitles WHERE id = ?")
        .bind(&sub_id)
        .execute(&state.db)
        .await;
    Json(json!({ "ok": true })).into_response()
}

async fn get_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let logs: Vec<_> = state.logs.read().await.iter().rev().cloned().collect();
    Json(json!({ "logs": logs })).into_response()
}

#[derive(Deserialize)]
struct ProbeReq {
    fid: Option<String>,
    item_id: Option<String>,
}

async fn debug_probe(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<ProbeReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let fid = if let Some(f) = req.fid.filter(|s| !s.is_empty()) {
        f
    } else if let Some(iid) = req.item_id.filter(|s| !s.is_empty()) {
        let row: Option<(Option<String>,)> =
            sqlx::query_as("SELECT quark_fid FROM media_items WHERE id = ?")
                .bind(&iid)
                .fetch_optional(&state.db)
                .await
                .unwrap_or(None);
        match row.and_then(|r| r.0) {
            Some(f) => f,
            None => return StatusCode::NOT_FOUND.into_response(),
        }
    } else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "fid or item_id required" }))).into_response();
    };

    let link = match state.quark.get_download_link(&fid).await {
        Ok(l) => l,
        Err(e) => {
            return (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": e.to_string() }))).into_response();
        }
    };
    let qcfg = state.quark.config_snapshot().await;
    let Ok(mut hdrs) = QuarkDriver::build_download_headers(&qcfg, &link.extra_cookies) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    hdrs.insert(reqwest::header::RANGE, "bytes=0-1023".parse().unwrap());
    let host = reqwest::Url::parse(&link.url)
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_string()));

    match state
        .http
        .get(&link.url)
        .headers(hdrs)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(r) => {
            let status = r.status().as_u16();
            let cr = r
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let ct = r
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let bytes = r.bytes().await.map(|b| b.len()).unwrap_or(0);
            Json(json!({
                "ok": status == 200 || status == 206,
                "fid": fid,
                "host": host,
                "status": status,
                "bytes_read": bytes,
                "content_range": cr,
                "content_type": ct
            }))
            .into_response()
        }
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

async fn list_users(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let admin = match require_admin(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT id, username, is_admin, created_at FROM users ORDER BY created_at ASC",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    let users: Vec<Value> = rows
        .into_iter()
        .map(|(id, username, is_admin, created_at)| {
            json!({
                "id": id,
                "username": username,
                "is_admin": is_admin != 0,
                "is_self": id == admin.id,
                "created_at": created_at
            })
        })
        .collect();
    Json(json!({ "users": users })).into_response()
}

#[derive(Deserialize)]
struct CreateUserReq {
    username: String,
    password: String,
    is_admin: Option<bool>,
}

async fn create_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<CreateUserReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let username = req.username.trim();
    if username.is_empty() || username.len() > 64 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "用户名长度需在 1–64 个字符之间" })),
        )
            .into_response();
    }
    if req.password.len() < 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "密码长度至少 4 位" })),
        )
            .into_response();
    }
    let hash = match crate::util::hash_password(&req.password) {
        Ok(h) => h,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("密码加密失败: {e}") })),
            )
                .into_response();
        }
    };
    let id = new_id();
    let is_admin = if req.is_admin.unwrap_or(false) { 1 } else { 0 };
    let now = now_unix();
    let res = sqlx::query(
        "INSERT INTO users (id, username, password_hash, is_admin, created_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(username)
    .bind(&hash)
    .bind(is_admin)
    .bind(now)
    .execute(&state.db)
    .await;

    match res {
        Ok(_) => {
            state
                .push_log("info", "admin", format!("Created user '{username}' (admin={is_admin})"))
                .await;
            Json(json!({
                "ok": true,
                "user": {
                    "id": id,
                    "username": username,
                    "is_admin": is_admin != 0,
                    "created_at": now
                }
            }))
            .into_response()
        }
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("UNIQUE") {
                (
                    StatusCode::CONFLICT,
                    Json(json!({ "error": format!("用户名「{username}」已存在") })),
                )
                    .into_response()
            } else {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": msg })),
                )
                    .into_response()
            }
        }
    }
}

#[derive(Deserialize)]
struct UpdatePasswordReq {
    password: String,
}

async fn update_user_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdatePasswordReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    if req.password.len() < 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "密码长度至少 4 位" })),
        )
            .into_response();
    }
    let existing: Option<(String,)> = sqlx::query_as("SELECT username FROM users WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some((username,)) = existing else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "用户不存在" })),
        )
            .into_response();
    };
    let hash = match crate::util::hash_password(&req.password) {
        Ok(h) => h,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("密码加密失败: {e}") })),
            )
                .into_response();
        }
    };
    let _ = sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
        .bind(&hash)
        .bind(&id)
        .execute(&state.db)
        .await;
    state
        .push_log("info", "admin", format!("Updated password for user '{username}'"))
        .await;
    Json(json!({ "ok": true })).into_response()
}

async fn delete_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let admin = match require_admin(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if id == admin.id {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "不能删除当前登录的用户" })),
        )
            .into_response();
    }
    let target: Option<(String, i64)> =
        sqlx::query_as("SELECT username, is_admin FROM users WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    let Some((username, is_admin)) = target else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "用户不存在" })),
        )
            .into_response();
    };
    if is_admin != 0 {
        let admin_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_admin = 1")
                .fetch_one(&state.db)
                .await
                .unwrap_or(0);
        if admin_count <= 1 {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "至少需要保留一个管理员用户" })),
            )
                .into_response();
        }
    }
    let _ = sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(&id)
        .execute(&state.db)
        .await;
    state
        .push_log("info", "admin", format!("Deleted user '{username}'"))
        .await;
    Json(json!({ "ok": true })).into_response()
}
