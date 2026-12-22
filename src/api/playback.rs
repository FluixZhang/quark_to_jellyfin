use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::auth::{require_auth, resolve_auth};
use crate::api::dto::{
    audio_transcode_media_source_dto, media_source_dto_with_probe, transcode_media_source_dto,
    user_data_dto,
};
use crate::db::models::{MediaItemRow, MediaSubtitleRow, UserDataRow};
use crate::state::AppState;
use crate::streaming::{
    stream_audio_transcode, stream_quark_file, stream_quark_transcode,
    stream_quark_transcode_segment,
};
use crate::util::{new_id, now_unix};

fn query_param_ci<'a>(query: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    query
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .filter(|s| !s.is_empty())
}

pub async fn playback_info(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<Value>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let real_item_id_norm = item_id.replace('-', "");
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&real_item_id_norm)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);

    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if item.quark_fid.is_none() || matches!(item.item_type.as_str(), "Series" | "Season" | "Folder") {
        return Json(json!({ "MediaSources": [], "PlaySessionId": new_id() })).into_response();
    }

    let subs: Vec<MediaSubtitleRow> =
        sqlx::query_as("SELECT * FROM media_subtitles WHERE item_id = ? ORDER BY stream_index ASC")
            .bind(&item.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();

    let requested_source_id: Option<String> = query_param_ci(&query, "mediaSourceId")
        .map(|s| s.to_string())
        .or_else(|| {
            body.as_ref().and_then(|Json(v)| {
                v.get("MediaSourceId")
                    .or_else(|| v.get("mediaSourceId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            })
        });

    let probed_streams = if state.ffmpeg_version.is_some() {
        match crate::streaming::probe::probe_and_cache(&state, &item.id, false).await {
            Ok((ps, _)) => Some(ps),
            Err(e) => {
                tracing::warn!(item_id = %item.id, "ffprobe unavailable, using fallback stream info: {e}");
                None
            }
        }
    } else {
        None
    };

    let mut sources = vec![media_source_dto_with_probe(
        &item,
        &subs,
        Some(&auth.token),
        probed_streams.as_deref(),
    )];
    let settings = state.settings_snapshot().await;
    let mut has_extra_sources = false;
    if settings.enable_transcode_sources {
        if let Some(fid) = item.quark_fid.as_deref() {
            match state.quark.get_transcode_streams(fid).await {
                Ok(tc_list) if !tc_list.is_empty() => {
                    has_extra_sources = true;
                    for tc in &tc_list {
                        sources.push(transcode_media_source_dto(&item, &subs, tc, Some(&auth.token)));
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(fid = %fid, "transcode sources unavailable, falling back to original only: {e}");
                }
            }
        }
    }
    if settings.enable_audio_transcode && state.ffmpeg_version.is_some() {
        has_extra_sources = true;
        sources.push(audio_transcode_media_source_dto(&item, &subs, Some(&auth.token)));
    }
    if has_extra_sources {
        // Label the original source clearly when extra transcode/AAC options are also present
        if let Some(obj) = sources[0].as_object_mut() {
            obj.insert("Name".into(), json!(format!("原画 - {}", item.name)));
        }
    }

    // Honor requested MediaSourceId (e.g. when Tsukimi switches quality/version):
    // move the matching source to index 0 so clients that pick MediaSources[0] play the selected quality,
    // while keeping the remaining sources available in the dropdown.
    if let Some(req_id) = requested_source_id.as_deref() {
        if let Some(pos) = sources
            .iter()
            .position(|s| s.get("Id").and_then(Value::as_str) == Some(req_id))
        {
            if pos > 0 {
                let selected = sources.remove(pos);
                sources.insert(0, selected);
            }
        }
    }

    let first_id = sources
        .first()
        .and_then(|s| s.get("Id").and_then(Value::as_str))
        .unwrap_or("-");
    tracing::info!(
        item_id = %item.id,
        requested_source_id = %requested_source_id.as_deref().unwrap_or("-"),
        first_source_id = %first_id,
        source_count = sources.len(),
        "playback_info"
    );

    Json(json!({
        "MediaSources": sources,
        "PlaySessionId": new_id()
    }))
    .into_response()
}

fn extract_client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = xff.split(',').next().map(str::trim).filter(|s| !s.is_empty()) {
            return first.strip_prefix("::ffff:").unwrap_or(first).to_string();
        }
    }
    if let Some(xri) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        let s = xri.trim();
        if !s.is_empty() {
            return s.strip_prefix("::ffff:").unwrap_or(s).to_string();
        }
    }
    match peer.map(|a| a.ip()) {
        Some(IpAddr::V6(v6)) => v6
            .to_ipv4_mapped()
            .map(|v4| v4.to_string())
            .unwrap_or_else(|| v6.to_string()),
        Some(ip) => ip.to_string(),
        None => "-".to_string(),
    }
}

pub async fn stream_video(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, None, &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_video_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, None, &headers, &query, Method::HEAD, Some(peer)).await
}

pub async fn stream_video_container(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, _container)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, None, &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_video_container_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, _container)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, None, &headers, &query, Method::HEAD, Some(peer)).await
}

pub async fn stream_video_source(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, source_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, Some(&source_id), &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_video_source_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, source_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, Some(&source_id), &headers, &query, Method::HEAD, Some(peer)).await
}

pub async fn stream_video_source_container(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, source_id, _container)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, Some(&source_id), &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_video_source_container_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, source_id, _container)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_video_impl(state, &item_id, Some(&source_id), &headers, &query, Method::HEAD, Some(peer)).await
}

async fn stream_video_impl(
    state: Arc<AppState>,
    item_id: &str,
    source_id: Option<&str>,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    method: Method,
    peer: Option<SocketAddr>,
) -> Response {
    // Internal loopback request from ffmpeg (only honored from 127.0.0.1 / ::1)
    let is_internal = peer.is_some_and(|p| p.ip().is_loopback())
        && query.get("internal").map(String::as_str) == Some("1");
    // Match Jellyfin/Emby behavior: MPV/VLC/Tsukimi often omit auth tokens on direct stream URLs
    let user_id = if is_internal {
        "internal-ffmpeg".to_string()
    } else {
        resolve_auth(&state, headers, query)
            .await
            .map(|u| u.id)
            .unwrap_or_else(|| "anonymous".to_string())
    };

    let effective_source_id = source_id.or_else(|| query_param_ci(query, "mediaSourceId"));

    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-");
    if !is_internal {
        tracing::info!(
            method = %method,
            item_id = %item_id,
            source_id = %effective_source_id.unwrap_or("-"),
            user_id = %user_id,
            range = %range,
            "stream request"
        );
    }

    // Tsukimi may put "{item_id}__tc_{res}" or "{item_id}__aac" in the {item_id} path segment itself
    let (real_item_id, item_tc_res, item_is_aac) = if let Some((id, res)) = item_id.split_once("__tc_") {
        if !id.is_empty() && !res.is_empty() {
            (id, Some(res), false)
        } else {
            (item_id, None, false)
        }
    } else if let Some(id) = item_id.strip_suffix("__aac") {
        if !id.is_empty() {
            (id, None, true)
        } else {
            (item_id, None, false)
        }
    } else {
        (item_id, None, false)
    };
    let effective_res = effective_source_id
        .and_then(|s| s.split_once("__tc_").map(|(_, r)| r))
        .filter(|r| !r.is_empty())
        .or(item_tc_res);
    let is_aac = item_is_aac
        || effective_source_id.is_some_and(|s| s.ends_with("__aac"));

    let real_item_id_norm = real_item_id.replace('-', "");
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&real_item_id_norm)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);

    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(fid) = item.quark_fid.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };

    if is_aac && !is_internal {
        let start_secs = query_param_ci(query, "startTimeTicks")
            .and_then(|s| s.parse::<u64>().ok())
            .map(|t| (t as f64) / 10_000_000.0)
            .unwrap_or(0.0);
        tracing::info!(
            item_id = %item.id,
            start_secs = start_secs,
            "routing stream to HTTP Matroska AAC audio transcode"
        );
        return stream_audio_transcode(
            state,
            fid,
            &item.id,
            &item.name,
            (item.file_size > 0).then_some(item.file_size as u64),
            start_secs,
            &user_id,
            extract_client_ip(headers, peer),
            headers,
            method,
        )
        .await;
    }

    if let Some(res) = effective_res {
        tracing::info!(
            item_id = %item.id,
            resolution = %res,
            "routing stream to Quark transcode proxy"
        );
        return stream_quark_transcode(
            state,
            fid,
            res,
            &item.id,
            &item.name,
            &user_id,
            extract_client_ip(headers, peer),
            headers,
            method,
        )
        .await;
    }

    stream_quark_file(
        state,
        fid,
        &item.id,
        &item.name,
        item.container.as_deref(),
        (item.file_size > 0).then_some(item.file_size as u64),
        true,
        &user_id,
        extract_client_ip(headers, peer),
        headers,
        method,
    )
    .await
}

pub async fn stream_transcode_segment(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, resolution)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let real_item_id = item_id
        .split_once("__tc_")
        .map(|(id, _)| id)
        .unwrap_or(&item_id);
    let Some(seg_url) = query.get("seg").map(String::as_str).filter(|s| !s.is_empty()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let real_item_id_norm = real_item_id.replace('-', "");
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&real_item_id_norm)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(fid) = item.quark_fid.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    stream_quark_transcode_segment(
        state,
        fid,
        &item.id,
        &item.name,
        &resolution,
        seg_url,
        extract_client_ip(&headers, Some(peer)),
        &headers,
        Method::GET,
    )
    .await
}

pub async fn stream_transcode_segment_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, resolution)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let real_item_id = item_id
        .split_once("__tc_")
        .map(|(id, _)| id)
        .unwrap_or(&item_id);
    let Some(seg_url) = query.get("seg").map(String::as_str).filter(|s| !s.is_empty()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let real_item_id_norm = real_item_id.replace('-', "");
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&real_item_id_norm)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(fid) = item.quark_fid.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    stream_quark_transcode_segment(
        state,
        fid,
        &item.id,
        &item.name,
        &resolution,
        seg_url,
        extract_client_ip(&headers, Some(peer)),
        &headers,
        Method::HEAD,
    )
    .await
}

pub async fn stream_subtitle_no_source(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, index, format)): Path<(String, i64, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_subtitle_impl(state, &item_id, index, &format, &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_subtitle_no_source_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, index, format)): Path<(String, i64, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_subtitle_impl(state, &item_id, index, &format, &headers, &query, Method::HEAD, Some(peer)).await
}

pub async fn stream_subtitle(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, _source_id, index, format)): Path<(String, String, i64, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_subtitle_impl(state, &item_id, index, &format, &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_subtitle_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, _source_id, index, format)): Path<(String, String, i64, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_subtitle_impl(state, &item_id, index, &format, &headers, &query, Method::HEAD, Some(peer)).await
}

pub async fn stream_subtitle_ticks(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, _source_id, index, _ticks, format)): Path<(String, String, i64, i64, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_subtitle_impl(state, &item_id, index, &format, &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_subtitle_ticks_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, _source_id, index, _ticks, format)): Path<(String, String, i64, i64, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_subtitle_impl(state, &item_id, index, &format, &headers, &query, Method::HEAD, Some(peer)).await
}

async fn stream_subtitle_impl(
    state: Arc<AppState>,
    item_id: &str,
    index: i64,
    format: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    method: Method,
    peer: Option<SocketAddr>,
) -> Response {
    let user_id = resolve_auth(&state, headers, query)
        .await
        .map(|u| u.id)
        .unwrap_or_else(|| "anonymous".to_string());
    let sub: Option<MediaSubtitleRow> = sqlx::query_as(
        "SELECT * FROM media_subtitles WHERE item_id = ? AND stream_index = ?",
    )
    .bind(item_id)
    .bind(index)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);

    let Some(sub) = sub else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(local_name) = sub.quark_fid.strip_prefix("local:") {
        let path = state.subtitles_dir.join(local_name);
        let Ok(bytes) = tokio::fs::read(&path).await else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut out_headers = HeaderMap::new();
        out_headers.insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static(crate::util::content_type_for_ext(format)),
        );
        if let Ok(v) = axum::http::HeaderValue::from_str(&bytes.len().to_string()) {
            out_headers.insert(axum::http::header::CONTENT_LENGTH, v);
        }
        return if method == Method::HEAD {
            (StatusCode::OK, out_headers, axum::body::Body::empty()).into_response()
        } else {
            (StatusCode::OK, out_headers, axum::body::Body::from(bytes)).into_response()
        };
    }
    // Always proxy subtitles so browsers/players get them cleanly without Cookie issues
    stream_quark_file(
        state,
        &sub.quark_fid,
        item_id,
        &sub.file_name,
        Some(format),
        None,
        false,
        &user_id,
        extract_client_ip(headers, peer),
        headers,
        method,
    )
    .await
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct ProgressReq {
    pub item_id: Option<String>,
    pub position_ticks: Option<i64>,
}

pub async fn playing_start(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<ProgressReq>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Some(Json(req)) = body {
        if let Some(item_id) = req.item_id {
            let pos = req.position_ticks.unwrap_or(0).max(0);
            let _ = upsert_progress(&state, &auth.id, &item_id, pos, false).await;
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

pub async fn playing_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<ProgressReq>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Some(Json(req)) = body {
        if let Some(item_id) = req.item_id {
            if let Some(pos) = req.position_ticks {
                let _ = upsert_progress(&state, &auth.id, &item_id, pos.max(0), false).await;
            }
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

pub async fn playing_stopped(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<ProgressReq>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Some(Json(req)) = body {
        if let Some(item_id) = req.item_id {
            let pos = req.position_ticks.unwrap_or(0).max(0);
            let _ = upsert_progress(&state, &auth.id, &item_id, pos, true).await;
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn upsert_progress(
    state: &AppState,
    user_id: &str,
    item_id: &str,
    pos_ticks: i64,
    is_stop: bool,
) -> anyhow::Result<()> {
    let now = now_unix();
    let duration_ms: Option<(i64,)> =
        sqlx::query_as("SELECT duration_ms FROM media_items WHERE id = ?")
            .bind(item_id)
            .fetch_optional(&state.db)
            .await?;
    let runtime_ticks = duration_ms
        .map(|d| crate::api::dto::duration_to_ticks(d.0))
        .unwrap_or(0);
    let mark_played = is_stop
        && runtime_ticks > 0
        && (pos_ticks as f64) >= (runtime_ticks as f64) * 0.9;
    let final_pos = if mark_played { 0 } else { pos_ticks };

    sqlx::query(
        "INSERT INTO user_data (user_id, item_id, playback_position_ticks, played, play_count, last_played_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, item_id) DO UPDATE SET
            playback_position_ticks = excluded.playback_position_ticks,
            played = CASE WHEN excluded.played = 1 THEN 1 ELSE user_data.played END,
            play_count = CASE WHEN excluded.played = 1 THEN user_data.play_count + 1 ELSE user_data.play_count END,
            last_played_at = excluded.last_played_at",
    )
    .bind(user_id)
    .bind(item_id)
    .bind(final_pos)
    .bind(if mark_played { 1 } else { 0 })
    .bind(if mark_played { 1 } else { 0 })
    .bind(now)
    .execute(&state.db)
    .await?;
    Ok(())
}

pub async fn mark_played(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((_uid, item_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_played_flag(&state, &headers, &query, &item_id, true).await
}

pub async fn mark_unplayed(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((_uid, item_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_played_flag(&state, &headers, &query, &item_id, false).await
}

pub async fn mark_played_no_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_played_flag(&state, &headers, &query, &item_id, true).await
}

pub async fn mark_unplayed_no_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_played_flag(&state, &headers, &query, &item_id, false).await
}

async fn set_played_flag(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    item_id: &str,
    played: bool,
) -> Response {
    let auth = match require_auth(state, headers, query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = now_unix();
    let _ = sqlx::query(
        "INSERT INTO user_data (user_id, item_id, playback_position_ticks, played, play_count, last_played_at)
         VALUES (?, ?, 0, ?, ?, ?)
         ON CONFLICT(user_id, item_id) DO UPDATE SET
            playback_position_ticks = 0,
            played = excluded.played,
            play_count = CASE WHEN excluded.played = 1 THEN MAX(1, user_data.play_count + 1) ELSE 0 END,
            last_played_at = excluded.last_played_at",
    )
    .bind(&auth.id)
    .bind(item_id)
    .bind(if played { 1 } else { 0 })
    .bind(if played { 1 } else { 0 })
    .bind(now)
    .execute(&state.db)
    .await;

    let ud: Option<UserDataRow> =
        sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
            .bind(&auth.id)
            .bind(item_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    Json(user_data_dto(ud.as_ref(), None, item_id)).into_response()
}

pub async fn mark_favorite(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((_uid, item_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_favorite_flag(&state, &headers, &query, &item_id, true).await
}

pub async fn unmark_favorite(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((_uid, item_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_favorite_flag(&state, &headers, &query, &item_id, false).await
}

pub async fn mark_favorite_no_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_favorite_flag(&state, &headers, &query, &item_id, true).await
}

pub async fn unmark_favorite_no_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    set_favorite_flag(&state, &headers, &query, &item_id, false).await
}

async fn set_favorite_flag(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    item_id: &str,
    fav: bool,
) -> Response {
    let auth = match require_auth(state, headers, query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let _ = sqlx::query(
        "INSERT INTO user_data (user_id, item_id, is_favorite) VALUES (?, ?, ?)
         ON CONFLICT(user_id, item_id) DO UPDATE SET is_favorite = excluded.is_favorite",
    )
    .bind(&auth.id)
    .bind(item_id)
    .bind(if fav { 1 } else { 0 })
    .execute(&state.db)
    .await;

    let ud: Option<UserDataRow> =
        sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
            .bind(&auth.id)
            .bind(item_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    Json(user_data_dto(ud.as_ref(), None, item_id)).into_response()
}
