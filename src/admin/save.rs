use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::api::auth::require_admin;
use crate::db::models::{LibraryRow, SaveTaskRow};
use crate::library::scanner::spawn_sync;
use crate::quark::parse_share_link;
use crate::state::AppState;
use crate::tasks::{fail_task, finish_task, log_task, start_task};
use crate::util::{new_id, now_unix};

fn join_display_path(base: &str, rel: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    let r = rel.trim_start_matches('/');
    if b.is_empty() {
        format!("/{r}")
    } else {
        format!("{b}/{r}")
    }
}

async fn log_diff_details(
    state: &Arc<AppState>,
    bg_tid: &str,
    target_path: &str,
    saved_paths: &[String],
    skipped_paths: &[String],
) {
    const MAX_PER_KIND: usize = 200;
    for rel in saved_paths.iter().take(MAX_PER_KIND) {
        log_task(state, bg_tid, "info", format!("新增: {}", join_display_path(target_path, rel))).await;
    }
    if saved_paths.len() > MAX_PER_KIND {
        log_task(
            state,
            bg_tid,
            "info",
            format!("... 其余 {} 个新增项已省略", saved_paths.len() - MAX_PER_KIND),
        )
        .await;
    }
    for rel in skipped_paths.iter().take(MAX_PER_KIND) {
        log_task(state, bg_tid, "info", format!("跳过（已存在）: {}", join_display_path(target_path, rel))).await;
    }
    if skipped_paths.len() > MAX_PER_KIND {
        log_task(
            state,
            bg_tid,
            "info",
            format!("... 其余 {} 个跳过项已省略", skipped_paths.len() - MAX_PER_KIND),
        )
        .await;
    }
}

#[derive(Deserialize)]
pub struct ParseShareReq {
    pub url: String,
    pub passcode: Option<String>,
    pub pdir_fid: Option<String>,
}

pub async fn parse_share(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<ParseShareReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let (pwd_id, extracted_pwd) = match parse_share_link(&req.url) {
        Ok(v) => v,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };
    let passcode = req
        .passcode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(extracted_pwd);

    let (stoken, title) = match state.quark.get_share_token(&pwd_id, &passcode).await {
        Ok(v) => v,
        Err(e) => {
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };
    let pdir = req.pdir_fid.as_deref().unwrap_or("0");
    match state.quark.list_share_files(&pwd_id, &stoken, pdir).await {
        Ok(files) => Json(json!({
            "pwd_id": pwd_id,
            "passcode": passcode,
            "title": title,
            "stoken": stoken,
            "pdir_fid": pdir,
            "files": files
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ExecuteSaveReq {
    pub url: String,
    pub passcode: Option<String>,
    pub pdir_fid: Option<String>,
    pub fid_list: Option<Vec<String>>,
    pub target_fid: String,
    pub target_path: Option<String>,
    pub library_id: Option<String>,
    pub auto_sync: Option<bool>,
    pub save_as_task: Option<bool>,
    pub task_name: Option<String>,
    pub interval_secs: Option<i64>,
}

pub async fn execute_save(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<ExecuteSaveReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let (pwd_id, extracted_pwd) = match parse_share_link(&req.url) {
        Ok(v) => v,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };
    let passcode = req
        .passcode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(extracted_pwd);

    let pdir = req.pdir_fid.as_deref().unwrap_or("0");
    let target_fid = req.target_fid.trim();
    if target_fid.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "请选择目标目录" }))).into_response();
    }
    let target_path = req.target_path.clone().unwrap_or_else(|| "/".to_string());

    let bg_tid = start_task(&state, "save", format!("转存分享 {pwd_id} → {target_path}"), "manual", 1).await;
    let diff = match state
        .quark
        .save_share_diff(&pwd_id, &passcode, pdir, target_fid, req.fid_list.as_deref())
        .await
    {
        Ok(v) => v,
        Err(e) => {
            fail_task(&state, &bg_tid, e.to_string()).await;
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };
    let saved = diff.saved;
    let skipped = diff.skipped;
    let title = diff.title;
    log_diff_details(&state, &bg_tid, &target_path, &diff.saved_paths, &diff.skipped_paths).await;

    let auto_sync = req.auto_sync.unwrap_or(true);
    let mut synced_library: Option<String> = None;
    if auto_sync && saved > 0 {
        synced_library = trigger_sync_for_target(
            state.clone(),
            req.library_id.as_deref(),
            target_fid,
            &target_path,
        )
        .await;
    }
    if synced_library.is_some() {
        log_task(&state, &bg_tid, "info", "已自动触发对应媒体库增量同步").await;
    }
    finish_task(&state, &bg_tid, format!("新增 {saved}, 跳过 {skipped}")).await;

    let mut created_task: Option<SaveTaskRow> = None;
    if req.save_as_task.unwrap_or(false) {
        let now = now_unix();
        let tid = new_id();
        let name = req
            .task_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| if title.is_empty() { pwd_id.clone() } else { title.clone() });
        let interval = req.interval_secs.unwrap_or(3600).max(0);
        let msg = format!("首次转存: 新增 {saved}, 跳过 {skipped}");
        let _ = sqlx::query(
            "INSERT INTO save_tasks (
                id, name, share_url, pwd_id, passcode, target_fid, target_path,
                library_id, auto_sync, enabled, interval_secs,
                last_run_at, last_status, last_message, last_saved_count, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, 'ok', ?, ?, ?, ?)",
        )
        .bind(&tid)
        .bind(&name)
        .bind(req.url.trim())
        .bind(&pwd_id)
        .bind(&passcode)
        .bind(target_fid)
        .bind(&target_path)
        .bind(req.library_id.as_deref().filter(|s| !s.is_empty()))
        .bind(if auto_sync { 1 } else { 0 })
        .bind(interval)
        .bind(now)
        .bind(&msg)
        .bind(saved as i64)
        .bind(now)
        .bind(now)
        .execute(&state.db)
        .await;
        created_task = sqlx::query_as("SELECT * FROM save_tasks WHERE id = ?")
            .bind(&tid)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    }

    state
        .push_log(
            "info",
            "save",
            format!("Saved {saved} items (skipped {skipped}) from '{pwd_id}' to {target_path}"),
        )
        .await;

    Json(json!({
        "ok": true,
        "title": title,
        "saved": saved,
        "skipped": skipped,
        "synced_library": synced_library,
        "task": created_task
    }))
    .into_response()
}

pub async fn list_save_tasks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let tasks: Vec<SaveTaskRow> =
        sqlx::query_as("SELECT * FROM save_tasks ORDER BY created_at DESC")
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    Json(json!({ "tasks": tasks })).into_response()
}

#[derive(Deserialize)]
pub struct UpdateSaveTaskReq {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub auto_sync: Option<bool>,
    pub interval_secs: Option<i64>,
}

pub async fn update_save_task(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(req): Json<UpdateSaveTaskReq>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let existing: Option<SaveTaskRow> = sqlx::query_as("SELECT * FROM save_tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(mut task) = existing else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(n) = req.name.filter(|s| !s.trim().is_empty()) {
        task.name = n.trim().to_string();
    }
    if let Some(e) = req.enabled {
        task.enabled = if e { 1 } else { 0 };
    }
    if let Some(a) = req.auto_sync {
        task.auto_sync = if a { 1 } else { 0 };
    }
    if let Some(i) = req.interval_secs {
        task.interval_secs = i.max(0);
    }
    task.updated_at = now_unix();
    let _ = sqlx::query(
        "UPDATE save_tasks SET name=?, enabled=?, auto_sync=?, interval_secs=?, updated_at=? WHERE id=?",
    )
    .bind(&task.name)
    .bind(task.enabled)
    .bind(task.auto_sync)
    .bind(task.interval_secs)
    .bind(task.updated_at)
    .bind(&id)
    .execute(&state.db)
    .await;
    Json(json!({ "task": task })).into_response()
}

pub async fn delete_save_task(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let _ = sqlx::query("DELETE FROM save_tasks WHERE id = ?")
        .bind(&id)
        .execute(&state.db)
        .await;
    Json(json!({ "ok": true })).into_response()
}

pub async fn run_save_task_now(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers, &query).await {
        return r;
    }
    let task: Option<SaveTaskRow> = sqlx::query_as("SELECT * FROM save_tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(task) = task else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match execute_task_row(state, &task).await {
        Ok((saved, skipped, synced)) => Json(json!({
            "ok": true,
            "saved": saved,
            "skipped": skipped,
            "synced_library": synced
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

async fn execute_task_row(
    state: Arc<AppState>,
    task: &SaveTaskRow,
) -> anyhow::Result<(usize, usize, Option<String>)> {
    let now = now_unix();
    let bg_tid = start_task(&state, "save", format!("追更「{}」", task.name), "schedule", 1).await;
    let res = state
        .quark
        .save_share_diff(&task.pwd_id, &task.passcode, "0", &task.target_fid, None)
        .await;

    match res {
        Ok(diff) => {
            let saved = diff.saved;
            let skipped = diff.skipped;
            log_diff_details(
                &state,
                &bg_tid,
                &task.target_path,
                &diff.saved_paths,
                &diff.skipped_paths,
            )
            .await;
            let msg = format!("新增 {saved}, 跳过 {skipped}");
            let _ = sqlx::query(
                "UPDATE save_tasks SET last_run_at=?, last_status='ok', last_message=?, last_saved_count=?, updated_at=? WHERE id=?",
            )
            .bind(now)
            .bind(&msg)
            .bind(saved as i64)
            .bind(now)
            .bind(&task.id)
            .execute(&state.db)
            .await;

            let mut synced = None;
            if task.auto_sync != 0 && saved > 0 {
                synced = trigger_sync_for_target(
                    state.clone(),
                    task.library_id.as_deref(),
                    &task.target_fid,
                    &task.target_path,
                )
                .await;
                log_task(&state, &bg_tid, "info", "已触发对应媒体库增量同步").await;
            }
            finish_task(&state, &bg_tid, msg).await;
            Ok((saved, skipped, synced))
        }
        Err(e) => {
            let _ = sqlx::query(
                "UPDATE save_tasks SET last_run_at=?, last_status='failed', last_message=?, updated_at=? WHERE id=?",
            )
            .bind(now)
            .bind(e.to_string())
            .bind(now)
            .bind(&task.id)
            .execute(&state.db)
            .await;
            fail_task(&state, &bg_tid, e.to_string()).await;
            Err(e)
        }
    }
}

async fn trigger_sync_for_target(
    state: Arc<AppState>,
    explicit_lib_id: Option<&str>,
    target_fid: &str,
    target_path: &str,
) -> Option<String> {
    if let Some(lid) = explicit_lib_id.filter(|s| !s.is_empty()) {
        spawn_sync(
            state,
            lid.to_string(),
            Some(target_fid.to_string()),
            Some(target_path.to_string()),
            "save".to_string(),
        );
        return Some(lid.to_string());
    }
    let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    let p_norm = target_path.trim().to_ascii_lowercase();
    if let Some(lib) = libs.into_iter().find(|l| {
        if l.quark_fid == target_fid {
            return true;
        }
        let lp = l.quark_path.trim().to_ascii_lowercase();
        !lp.is_empty() && lp != "/" && p_norm.starts_with(&lp)
    }) {
        let lid = lib.id.clone();
        spawn_sync(
            state,
            lid.clone(),
            if lib.quark_fid == target_fid {
                None
            } else {
                Some(target_fid.to_string())
            },
            Some(target_path.to_string()),
            "save".to_string(),
        );
        return Some(lid);
    }
    None
}

pub fn spawn_save_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let s = state.settings_snapshot().await;
            if s.quark_cookie.trim().is_empty() {
                continue;
            }
            let now = now_unix();
            let tasks: Vec<SaveTaskRow> = sqlx::query_as(
                "SELECT * FROM save_tasks WHERE enabled = 1 AND interval_secs > 0",
            )
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();

            for t in tasks {
                let due = match t.last_run_at {
                    None => true,
                    Some(last) => now - last >= t.interval_secs.max(300),
                };
                if due {
                    let st = state.clone();
                    tokio::spawn(async move {
                        let _ = execute_task_row(st, &t).await;
                    });
                }
            }
        }
    });
}
