use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::auth::{require_auth, resolve_auth};
use crate::api::dto::{
    audio_transcode_media_source_dto, duration_to_secs, estimate_quark_bitrate,
    estimate_source_bitrate, media_source_dto_with_probe, transcode_media_source_dto,
    user_data_dto,
};
use crate::db::models::{MediaItemRow, MediaSubtitleRow, UserDataRow};
use crate::state::AppState;
use crate::streaming::hls::{
    render_master_playlist, render_media_playlist, target_height_for_bitrate, HlsTranscodeParams,
};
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

fn body_or_query_i64(query: &HashMap<String, String>, body: Option<&Value>, pascal: &str, camel: &str) -> Option<i64> {
    query_param_ci(query, camel)
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| {
            body.and_then(|v| {
                v.get(pascal)
                    .or_else(|| v.get(camel))
                    .and_then(Value::as_i64)
            })
        })
}

fn body_or_query_bool(query: &HashMap<String, String>, body: Option<&Value>, pascal: &str, camel: &str) -> Option<bool> {
    query_param_ci(query, camel)
        .map(|s| matches!(s.to_ascii_lowercase().as_str(), "true" | "1"))
        .or_else(|| {
            body.and_then(|v| {
                v.get(pascal)
                    .or_else(|| v.get(camel))
                    .and_then(Value::as_bool)
            })
        })
}

/// Determine whether the client explicitly chose a secondary/non-default audio track.
/// Clients commonly send the container's first audio track (e.g. index 1 TrueHD) or default track
/// automatically even when `DefaultAudioStreamIndex` promoted a later AAC track; none of those
/// should be misclassified as an explicit user override that forces local CPU transcoding.
pub fn is_explicit_non_default_audio(
    req_audio_idx: Option<i64>,
    probed: Option<&[crate::streaming::probe::ProbedStream]>,
) -> bool {
    let Some(idx) = req_audio_idx.filter(|&i| i >= 0) else {
        return false;
    };
    let Some(streams) = probed else {
        return false;
    };
    let preferred = crate::streaming::probe::preferred_audio_stream_index(streams);
    if preferred == Some(idx) {
        return false;
    }
    let first_audio = streams
        .iter()
        .find(|s| s.codec_type == "audio")
        .map(|s| s.index);
    if first_audio == Some(idx) {
        return false;
    }
    let is_container_default = streams
        .iter()
        .any(|s| s.codec_type == "audio" && s.index == idx && s.is_default);
    !is_container_default
}

/// Select the best Quark cloud transcode stream whose estimated bitrate fits `target_bps`
/// (with 15% tolerance). When `allow_over_fallback` is true (e.g. `quark_only` mode), falls back
/// to the lowest-bitrate stream available even if all streams exceed `target_bps`.
pub fn pick_quark_stream_for_bitrate<'a>(
    streams: &'a [crate::quark::TranscodeStream],
    duration_secs: f64,
    target_bps: i64,
    allow_over_fallback: bool,
) -> Option<(&'a crate::quark::TranscodeStream, i64)> {
    if streams.is_empty() {
        return None;
    }
    let ceiling = ((target_bps as f64) * 1.15) as i64;
    let mut candidates: Vec<(&crate::quark::TranscodeStream, i64)> = streams
        .iter()
        .map(|s| (s, estimate_quark_bitrate(s, duration_secs)))
        .collect();
    // Pick the highest-bitrate stream that fits within ceiling
    let best_fit = candidates
        .iter()
        .copied()
        .filter(|(_, br)| *br <= ceiling)
        .max_by_key(|(_, br)| *br);
    if best_fit.is_some() {
        return best_fit;
    }
    if allow_over_fallback {
        candidates.sort_by_key(|(_, br)| *br);
        return candidates.first().copied();
    }
    None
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

    let body_val = body.as_ref().map(|Json(v)| v);
    let requested_source_id: Option<String> = query_param_ci(&query, "mediaSourceId")
        .map(|s| s.to_string())
        .or_else(|| {
            body_val.and_then(|v| {
                v.get("MediaSourceId")
                    .or_else(|| v.get("mediaSourceId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            })
        });
    let max_streaming_bitrate =
        body_or_query_i64(&query, body_val, "MaxStreamingBitrate", "maxStreamingBitrate");
    let req_audio_idx =
        body_or_query_i64(&query, body_val, "AudioStreamIndex", "audioStreamIndex");
    let enable_direct_play =
        body_or_query_bool(&query, body_val, "EnableDirectPlay", "enableDirectPlay");
    let enable_transcoding =
        body_or_query_bool(&query, body_val, "EnableTranscoding", "enableTranscoding");

    // Never block PlaybackInfo waiting up to 15s for ffprobe:
    // read cached probe instantly (0 ms) and kick off deduplicated background probe on miss.
    let probed_streams = if let Some((ps, _)) =
        crate::streaming::probe::load_cached_probe(&state.db, &item.id).await
    {
        Some(ps)
    } else {
        crate::streaming::probe::spawn_background_probe(state.clone(), item.id.clone());
        None
    };

    let mut sources = vec![media_source_dto_with_probe(
        &item,
        &subs,
        Some(&auth.token),
        probed_streams.as_deref(),
    )];
    let settings = state.settings_snapshot().await;
    let play_session_id = new_id();

    // Fetch Quark cloud transcodes once if either manual multi-source OR adaptive Quark transcode needs it
    let need_quark_streams = settings.enable_transcode_sources
        || matches!(settings.transcode_mode.as_str(), "hybrid" | "quark_only");
    let quark_tc_streams: Vec<crate::quark::TranscodeStream> = if need_quark_streams {
        if let Some(fid) = item.quark_fid.as_deref() {
            match state.quark.get_transcode_streams(fid).await {
                Ok(list) => list,
                Err(e) => {
                    tracing::warn!(fid = %fid, "transcode sources unavailable: {e}");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let mut has_extra_sources = false;
    if settings.enable_transcode_sources && !quark_tc_streams.is_empty() {
        has_extra_sources = true;
        for tc in &quark_tc_streams {
            sources.push(transcode_media_source_dto(&item, &subs, tc, Some(&auth.token)));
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
        let req_id_norm = req_id.replace('-', "");
        if let Some(pos) = sources.iter().position(|s| {
            s.get("Id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == req_id || id == req_id_norm)
        }) {
            if pos > 0 {
                let selected = sources.remove(pos);
                sources.insert(0, selected);
            }
        }
    }

    // Adaptive bitrate transcoding (MaxStreamingBitrate):
    // Apply only when the primary selected source is the original source (not explicit __tc_ or __aac)
    let first_is_original = sources
        .first()
        .and_then(|s| s.get("Id").and_then(Value::as_str))
        .is_some_and(|id| !id.contains("__tc_") && !id.ends_with("__aac"));

    let mut transcode_decision = "direct_play".to_string();
    if first_is_original
        && settings.transcode_mode != "off"
        && enable_transcoding != Some(false)
    {
        let source_bitrate = estimate_source_bitrate(&item, probed_streams.as_deref());
        let bitrate_exceeds = max_streaming_bitrate
            .is_some_and(|max_b| max_b > 0 && max_b < source_bitrate);
        let force_tc = enable_direct_play == Some(false);

        if bitrate_exceeds || force_tc {
            let target_bps = max_streaming_bitrate
                .filter(|&b| b > 0)
                .unwrap_or(4_000_000)
                .clamp(300_000, 40_000_000);
            let non_default_audio = is_explicit_non_default_audio(req_audio_idx, probed_streams.as_deref());
            let dur_secs = duration_to_secs(item.duration_ms);

            // Step 1: Prefer Quark cloud transcode (0 CPU, low bandwidth) unless local_only or non-default audio in hybrid
            let try_quark = match settings.transcode_mode.as_str() {
                "quark_only" => true,
                "hybrid" => !non_default_audio,
                _ => false,
            };
            let picked_quark = if try_quark {
                pick_quark_stream_for_bitrate(
                    &quark_tc_streams,
                    dur_secs,
                    target_bps,
                    settings.transcode_mode == "quark_only",
                )
            } else {
                None
            };

            if let Some((tc, est_bps)) = picked_quark {
                let is_hls = tc
                    .url
                    .split('?')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .ends_with(".m3u8");
                let tc_url = if is_hls {
                    format!(
                        "/Videos/{}/tc_hls/{}.m3u8?PlaySessionId={}&MediaSourceId={}&TranscodeReasons=ContainerBitrateExceedsLimit&api_key={}",
                        item.id, tc.resolution, play_session_id, item.id, auth.token
                    )
                } else {
                    format!(
                        "/Videos/{}/stream.mp4?static=true&mediaSourceId={}__tc_{}&PlaySessionId={}&TranscodeReasons=ContainerBitrateExceedsLimit&api_key={}",
                        item.id, item.id, tc.resolution, play_session_id, auth.token
                    )
                };
                if let Some(obj) = sources[0].as_object_mut() {
                    obj.insert("SupportsDirectPlay".into(), json!(false));
                    obj.insert("SupportsDirectStream".into(), json!(false));
                    obj.insert("SupportsTranscoding".into(), json!(true));
                    obj.insert(
                        "TranscodingSubProtocol".into(),
                        json!(if is_hls { "hls" } else { "http" }),
                    );
                    obj.insert(
                        "TranscodingContainer".into(),
                        json!(if is_hls { "ts" } else { "mp4" }),
                    );
                    obj.insert("TranscodingUrl".into(), json!(tc_url));
                    obj.remove("DirectStreamUrl");
                }
                transcode_decision = format!(
                    "quark:{}({:.1}Mbps<=target:{:.1}Mbps)",
                    tc.resolution,
                    (est_bps as f64) / 1_000_000.0,
                    (target_bps as f64) / 1_000_000.0
                );
            } else if matches!(settings.transcode_mode.as_str(), "hybrid" | "local_only")
                && state.ffmpeg_version.is_some()
            {
                // Step 2: Fallback to local FFmpeg throttled VOD HLS transcoding
                let video_bps = (target_bps - 192_000).clamp(250_000, 25_000_000) as u64;
                let max_h = target_height_for_bitrate(target_bps as u64, settings.ffmpeg_max_height);
                let mut tc_url = format!(
                    "/Videos/{}/master.m3u8?PlaySessionId={}&MediaSourceId={}&VideoBitrate={}&MaxHeight={}&TranscodeReasons=ContainerBitrateExceedsLimit&api_key={}",
                    item.id, play_session_id, item.id, video_bps, max_h, auth.token
                );
                if let Some(aidx) = req_audio_idx.filter(|&i| i >= 0) {
                    tc_url.push_str(&format!("&AudioStreamIndex={aidx}"));
                }
                if let Some(obj) = sources[0].as_object_mut() {
                    obj.insert("SupportsDirectPlay".into(), json!(false));
                    obj.insert("SupportsDirectStream".into(), json!(false));
                    obj.insert("SupportsTranscoding".into(), json!(true));
                    obj.insert("TranscodingSubProtocol".into(), json!("hls"));
                    obj.insert("TranscodingContainer".into(), json!("ts"));
                    obj.insert("TranscodingUrl".into(), json!(tc_url));
                    obj.remove("DirectStreamUrl");
                }
                transcode_decision = format!(
                    "local_ffmpeg:{}p@{:.1}Mbps(non_default_audio={})",
                    max_h,
                    (video_bps as f64) / 1_000_000.0,
                    non_default_audio
                );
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
        max_streaming_bitrate = ?max_streaming_bitrate,
        decision = %transcode_decision,
        first_source_id = %first_id,
        source_count = sources.len(),
        "playback_info"
    );

    Json(json!({
        "MediaSources": sources,
        "PlaySessionId": play_session_id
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
    // Internal loopback request from ffmpeg/ffprobe (only honored from 127.0.0.1 / ::1)
    let is_internal = peer.is_some_and(|p| p.ip().is_loopback())
        && query.get("internal").map(String::as_str) == Some("1");
    let is_probe = is_internal && query.get("probe").map(String::as_str) == Some("1");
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
        !is_probe,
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

pub async fn stream_quark_hls_master(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, resolution_m3u8)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_quark_hls_impl(state, &item_id, &resolution_m3u8, &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_quark_hls_master_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, resolution_m3u8)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stream_quark_hls_impl(state, &item_id, &resolution_m3u8, &headers, &query, Method::HEAD, Some(peer)).await
}

async fn stream_quark_hls_impl(
    state: Arc<AppState>,
    item_id: &str,
    resolution_raw: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    method: Method,
    peer: Option<SocketAddr>,
) -> Response {
    let resolution = resolution_raw.strip_suffix(".m3u8").unwrap_or(resolution_raw);
    let user_id = resolve_auth(&state, headers, query)
        .await
        .map(|u| u.id)
        .unwrap_or_else(|| "anonymous".to_string());
    let norm_id = item_id.replace('-', "");
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&norm_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(fid) = item.quark_fid.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    stream_quark_transcode(
        state,
        fid,
        resolution,
        &item.id,
        &item.name,
        &user_id,
        extract_client_ip(headers, peer),
        headers,
        method,
    )
    .await
}

pub async fn stream_local_hls_master(
    State(state): State<Arc<AppState>>,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    local_hls_master_impl(state, &item_id, &query, raw_query.as_deref().unwrap_or(""), Method::GET).await
}

pub async fn stream_local_hls_master_head(
    State(state): State<Arc<AppState>>,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    local_hls_master_impl(state, &item_id, &query, raw_query.as_deref().unwrap_or(""), Method::HEAD).await
}

async fn local_hls_master_impl(
    state: Arc<AppState>,
    item_id: &str,
    query: &HashMap<String, String>,
    raw_query: &str,
    method: Method,
) -> Response {
    let norm_id = item_id.replace('-', "");
    let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM media_items WHERE id = ?")
        .bind(&norm_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    if exists.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let settings = state.settings_snapshot().await;
    let video_bps = query_param_ci(query, "VideoBitrate")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(3_500_000)
        .clamp(250_000, 25_000_000);
    let max_h = query_param_ci(query, "MaxHeight")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or_else(|| target_height_for_bitrate(video_bps, settings.ffmpeg_max_height))
        .min(settings.ffmpeg_max_height.clamp(360, 2160));
    let body = render_master_playlist(video_bps, max_h, raw_query);
    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.apple.mpegurl"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(v) = HeaderValue::from_str(&body.len().to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    if method == Method::HEAD {
        (StatusCode::OK, h, axum::body::Body::empty()).into_response()
    } else {
        (StatusCode::OK, h, axum::body::Body::from(body)).into_response()
    }
}

pub async fn stream_local_hls_media(
    State(state): State<Arc<AppState>>,
    Path(item_id): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    local_hls_media_impl(state, &item_id, raw_query.as_deref().unwrap_or(""), Method::GET).await
}

pub async fn stream_local_hls_media_head(
    State(state): State<Arc<AppState>>,
    Path(item_id): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    local_hls_media_impl(state, &item_id, raw_query.as_deref().unwrap_or(""), Method::HEAD).await
}

async fn local_hls_media_impl(
    state: Arc<AppState>,
    item_id: &str,
    raw_query: &str,
    method: Method,
) -> Response {
    let norm_id = item_id.replace('-', "");
    let row: Option<(i64,)> = sqlx::query_as("SELECT duration_ms FROM media_items WHERE id = ?")
        .bind(&norm_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some((duration_ms,)) = row else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let dur_secs = duration_to_secs(duration_ms);
    let body = render_media_playlist(dur_secs, raw_query);
    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.apple.mpegurl"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(v) = HeaderValue::from_str(&body.len().to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    if method == Method::HEAD {
        (StatusCode::OK, h, axum::body::Body::empty()).into_response()
    } else {
        (StatusCode::OK, h, axum::body::Body::from(body)).into_response()
    }
}

pub async fn stream_local_hls_segment(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, segment)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    local_hls_segment_impl(state, &item_id, &segment, &headers, &query, Method::GET, Some(peer)).await
}

pub async fn stream_local_hls_segment_head(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((item_id, segment)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    local_hls_segment_impl(state, &item_id, &segment, &headers, &query, Method::HEAD, Some(peer)).await
}

async fn local_hls_segment_impl(
    state: Arc<AppState>,
    item_id: &str,
    segment_raw: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    method: Method,
    peer: Option<SocketAddr>,
) -> Response {
    let seg_str = segment_raw.strip_suffix(".ts").unwrap_or(segment_raw);
    let Ok(seg_index) = seg_str.parse::<u32>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let norm_id = item_id.replace('-', "");
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&norm_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let Some(item) = item else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(fid) = item.quark_fid.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let user_id = resolve_auth(&state, headers, query)
        .await
        .map(|u| u.id)
        .unwrap_or_else(|| "anonymous".to_string());
    let settings = state.settings_snapshot().await;
    let video_bitrate = query_param_ci(query, "VideoBitrate")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(3_500_000)
        .clamp(250_000, 25_000_000);
    let max_height = query_param_ci(query, "MaxHeight")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or_else(|| target_height_for_bitrate(video_bitrate, settings.ffmpeg_max_height))
        .min(settings.ffmpeg_max_height.clamp(360, 2160));
    let audio_stream_index = query_param_ci(query, "AudioStreamIndex")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&i| i >= 0);
    let session_key = query_param_ci(query, "PlaySessionId")
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            format!(
                "{}_{}_{}_{}",
                item.id,
                video_bitrate,
                max_height,
                audio_stream_index.unwrap_or(-1)
            )
        });
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let params = HlsTranscodeParams {
        session_key,
        item_id: item.id.clone(),
        fid: fid.to_string(),
        item_name: item.name.clone(),
        user_id,
        client_ip: extract_client_ip(headers, peer),
        user_agent,
        duration_secs: duration_to_secs(item.duration_ms),
        video_bitrate,
        max_height,
        audio_stream_index,
    };
    state
        .hls_manager
        .serve_segment(state.clone(), params, seg_index, method)
        .await
}

pub async fn stop_active_encodings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers, &query).await {
        return r;
    }
    if let Some(psid) = query_param_ci(&query, "PlaySessionId") {
        state.hls_manager.stop_session(&state, psid).await;
    }
    StatusCode::NO_CONTENT.into_response()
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
    let norm_item_id = item_id.replace('-', "");
    let sub: Option<MediaSubtitleRow> = sqlx::query_as(
        "SELECT * FROM media_subtitles WHERE item_id = ? AND stream_index = ?",
    )
    .bind(&norm_item_id)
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
        &norm_item_id,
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
    pub play_session_id: Option<String>,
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
        if let Some(psid) = req.play_session_id.as_deref().filter(|s| !s.is_empty()) {
            state.hls_manager.stop_session(&state, psid).await;
        }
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
    let item_id = item_id.replace('-', "");
    let now = now_unix();
    let duration_ms: Option<(i64,)> =
        sqlx::query_as("SELECT duration_ms FROM media_items WHERE id = ?")
            .bind(&item_id)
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
    .bind(&item_id)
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
    let item_id = item_id.replace('-', "");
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
    .bind(&item_id)
    .bind(if played { 1 } else { 0 })
    .bind(if played { 1 } else { 0 })
    .bind(now)
    .execute(&state.db)
    .await;

    let ud: Option<UserDataRow> =
        sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
            .bind(&auth.id)
            .bind(&item_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    Json(user_data_dto(ud.as_ref(), None, &item_id)).into_response()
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
    let item_id = item_id.replace('-', "");
    let _ = sqlx::query(
        "INSERT INTO user_data (user_id, item_id, is_favorite) VALUES (?, ?, ?)
         ON CONFLICT(user_id, item_id) DO UPDATE SET is_favorite = excluded.is_favorite",
    )
    .bind(&auth.id)
    .bind(&item_id)
    .bind(if fav { 1 } else { 0 })
    .execute(&state.db)
    .await;

    let ud: Option<UserDataRow> =
        sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
            .bind(&auth.id)
            .bind(&item_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    Json(user_data_dto(ud.as_ref(), None, &item_id)).into_response()
}

pub async fn get_item_user_data(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let item_id = item_id.replace('-', "");
    let ud: Option<UserDataRow> =
        sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
            .bind(&auth.id)
            .bind(&item_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    Json(user_data_dto(ud.as_ref(), None, &item_id)).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct UpdateUserDataReq {
    pub playback_position_ticks: Option<i64>,
    pub play_count: Option<i64>,
    pub is_favorite: Option<bool>,
    pub played: Option<bool>,
    pub last_played_date: Option<String>,
}

pub async fn update_item_user_data(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<UpdateUserDataReq>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let item_id = item_id.replace('-', "");
    let existing: Option<UserDataRow> =
        sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
            .bind(&auth.id)
            .bind(&item_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);

    let req = body.map(|Json(r)| r).unwrap_or_default();
    let pos = req
        .playback_position_ticks
        .map(|p| p.max(0))
        .unwrap_or_else(|| existing.as_ref().map(|e| e.playback_position_ticks).unwrap_or(0));
    let played = req
        .played
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or_else(|| existing.as_ref().map(|e| e.played).unwrap_or(0));
    let play_count = req
        .play_count
        .map(|c| c.max(0))
        .unwrap_or_else(|| existing.as_ref().map(|e| e.play_count).unwrap_or(0));
    let is_fav = req
        .is_favorite
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or_else(|| existing.as_ref().map(|e| e.is_favorite).unwrap_or(0));
    let last_played = req
        .last_played_date
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp())
        .or_else(|| existing.as_ref().and_then(|e| e.last_played_at))
        .or_else(|| Some(now_unix()));

    let _ = sqlx::query(
        "INSERT INTO user_data (user_id, item_id, playback_position_ticks, played, play_count, is_favorite, last_played_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, item_id) DO UPDATE SET
            playback_position_ticks = excluded.playback_position_ticks,
            played = excluded.played,
            play_count = excluded.play_count,
            is_favorite = excluded.is_favorite,
            last_played_at = excluded.last_played_at",
    )
    .bind(&auth.id)
    .bind(&item_id)
    .bind(pos)
    .bind(played)
    .bind(play_count)
    .bind(is_fav)
    .bind(last_played)
    .execute(&state.db)
    .await;

    let ud: Option<UserDataRow> =
        sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
            .bind(&auth.id)
            .bind(&item_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    Json(user_data_dto(ud.as_ref(), None, &item_id)).into_response()
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::quark::TranscodeStream;

    fn mk_tc(res: &str, size_mb: u64) -> TranscodeStream {
        TranscodeStream {
            resolution: res.to_string(),
            label: res.to_string(),
            url: format!("https://cdn.quark.cn/{res}.m3u8"),
            size: size_mb * 1024 * 1024,
            width: None,
            height: None,
            extra_cookies: vec![],
        }
    }

    #[test]
    fn picks_best_fitting_quark_stream_within_tolerance() {
        // 3600s video: 450MB ~= 1.05Mbps, 1800MB ~= 4.2Mbps, 4500MB ~= 10.5Mbps
        let streams = vec![
            mk_tc("super", 4500),
            mk_tc("high", 1800),
            mk_tc("normal", 450),
        ];
        // Target 4 Mbps (ceiling 4.6 Mbps): picks "high" (4.2 Mbps)
        let (picked, _) = pick_quark_stream_for_bitrate(&streams, 3600.0, 4_000_000, false).unwrap();
        assert_eq!(picked.resolution, "high");

        // Target 2 Mbps: picks "normal" (~1.05 Mbps)
        let (picked, _) = pick_quark_stream_for_bitrate(&streams, 3600.0, 2_000_000, false).unwrap();
        assert_eq!(picked.resolution, "normal");

        // Target 500 kbps: in hybrid (allow_over_fallback=false), returns None -> falls back to local FFmpeg
        assert!(pick_quark_stream_for_bitrate(&streams, 3600.0, 500_000, false).is_none());

        // Target 500 kbps: in quark_only (allow_over_fallback=true), returns lowest available ("normal")
        let (picked, _) = pick_quark_stream_for_bitrate(&streams, 3600.0, 500_000, true).unwrap();
        assert_eq!(picked.resolution, "normal");
    }

    #[test]
    fn does_not_misclassify_first_or_preferred_audio_as_override() {
        use crate::streaming::probe::ProbedStream;
        let mk_a = |index, codec: &str, is_default| ProbedStream {
            index,
            codec_type: "audio".into(),
            codec_name: codec.into(),
            width: None,
            height: None,
            channels: Some(2),
            sample_rate: Some("48000".into()),
            bit_rate: None,
            language: None,
            title: None,
            profile: None,
            pix_fmt: None,
            is_default,
        };
        let streams = vec![mk_a(1, "truehd", false), mk_a(2, "ac3", false), mk_a(3, "aac", false)];
        // Index 1 is first audio -> NOT override; Index 3 is preferred AAC -> NOT override; Index 2 -> explicit override
        assert!(!is_explicit_non_default_audio(Some(1), Some(&streams)));
        assert!(!is_explicit_non_default_audio(Some(3), Some(&streams)));
        assert!(is_explicit_non_default_audio(Some(2), Some(&streams)));
        assert!(!is_explicit_non_default_audio(None, Some(&streams)));
    }
}
