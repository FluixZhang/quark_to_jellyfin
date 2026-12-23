pub mod chunked;
pub mod hls;
pub mod probe;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::Stream;
use tokio::sync::OwnedSemaphorePermit;

use crate::quark::QuarkDriver;
use crate::state::{ActiveStreamInfo, AppState};
use crate::util::{content_type_for_ext, new_id, now_unix};

#[allow(clippy::too_many_arguments)]
pub async fn stream_quark_file(
    state: Arc<AppState>,
    fid: &str,
    item_id: &str,
    item_name: &str,
    container: Option<&str>,
    file_size: Option<u64>,
    allow_chunked: bool,
    user_id: &str,
    client_ip: String,
    req_headers: &HeaderMap,
    method: Method,
) -> Response {
    let settings = state.settings_snapshot().await;

    let range_hdr = req_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let if_range_hdr = req_headers
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let client_ua = req_headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let timeout = Duration::from_secs(settings.proxy_connect_timeout_secs.max(5));

    // Fast path: concurrent chunked prefetch + in-memory LRU cache (AList #4175)
    let is_single_range = range_hdr.as_deref().is_none_or(|r| !r.contains(','));
    if allow_chunked && settings.proxy_chunk_concurrency > 0 && is_single_range {
        if let Some(total) = file_size.filter(|&s| s > 0) {
            let (is_partial, start, end) = match range_hdr.as_deref() {
                Some(raw) => match chunked::parse_http_range(raw, total) {
                    Ok((s, e)) => (true, s, e),
                    Err(()) => {
                        let mut h = HeaderMap::new();
                        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{total}")) {
                            h.insert(header::CONTENT_RANGE, v);
                        }
                        return (StatusCode::RANGE_NOT_SATISFIABLE, h).into_response();
                    }
                },
                None => (false, 0, total - 1),
            };

            let requested_len = end - start + 1;
            let status = if is_partial {
                StatusCode::PARTIAL_CONTENT
            } else {
                StatusCode::OK
            };

            let build_headers = || {
                let mut h = HeaderMap::new();
                h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
                h.insert(
                    header::CONTENT_LENGTH,
                    HeaderValue::from_str(&requested_len.to_string()).unwrap(),
                );
                h.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(content_type_for_ext(container.unwrap_or(""))),
                );
                h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                if is_partial {
                    h.insert(
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")).unwrap(),
                    );
                }
                h
            };

            if method == Method::HEAD {
                return (status, build_headers(), Body::empty()).into_response();
            }

            let chunk_size = (settings.proxy_chunk_size_mb.clamp(2, 32) as u64) * 1024 * 1024;
            if requested_len <= 2 * 1024 * 1024 {
                // Serve tiny probes (e.g. MPV header/moov checks) from cache or HotRange if already present;
                // otherwise fall through to single-stream passthrough to avoid fetching a full chunk.
                if let Some(slice) = state.chunk_cache.try_get_hot_slice(fid, start, end) {
                    state
                        .proxy_tx_bytes
                        .fetch_add(slice.len() as u64, Ordering::Relaxed);
                    return (status, build_headers(), Body::from(slice)).into_response();
                }
                let idx = start / chunk_size;
                if idx == end / chunk_size {
                    let key = chunked::ChunkKey {
                        fid: fid.to_string(),
                        chunk_size,
                        index: idx,
                    };
                    if let Some(cached) = state.chunk_cache.try_get(&key).await {
                        let c_start = idx * chunk_size;
                        let s = (start - c_start) as usize;
                        let e = (end - c_start) as usize + 1;
                        if e <= cached.len() {
                            let slice = cached.slice(s..e);
                            state
                                .proxy_tx_bytes
                                .fetch_add(slice.len() as u64, Ordering::Relaxed);
                            return (status, build_headers(), Body::from(slice))
                                .into_response();
                        }
                    }
                }
            } else {
                // Do not hold an outer proxy_semaphore permit here: serve_chunked acquires
                // per-chunk permits internally so proxy_max_concurrent=1 cannot deadlock.
                return chunked::serve_chunked(
                    state,
                    fid,
                    item_id,
                    item_name,
                    container,
                    total,
                    user_id,
                    client_ip,
                    range_hdr.as_deref(),
                    client_ua,
                    is_partial,
                    start,
                    end,
                    chunk_size,
                    settings.proxy_chunk_concurrency.clamp(1, 16),
                    timeout,
                )
                .await;
            }
        }
    }

    // Single-stream proxy mode (internal network, attaches Quark Cookie/UA/Referer transparently)
    let sem = state.proxy_semaphore.read().await.clone();
    let Ok(permit) = sem.try_acquire_owned() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "too many concurrent streams").into_response();
    };

    // Try up to 2 attempts: initial cached link, then force refresh once on 401/403
    let mut attempt = 0u8;
    let upstream_resp = loop {
        attempt += 1;
        let link = match state.quark.get_download_link(fid).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(fid = %fid, "download link fetch failed: {e:#}");
                state
                    .push_log("error", "stream", format!("Link fetch failed ({fid}): {e}"))
                    .await;
                return (StatusCode::BAD_GATEWAY, format!("upstream error: {e}")).into_response();
            }
        };
        let qcfg = state.quark.config_snapshot().await;
        let mut up_headers = match QuarkDriver::build_download_headers(&qcfg, &link.extra_cookies) {
            Ok(h) => h,
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, format!("header error: {e}")).into_response();
            }
        };
        if let Some(ref r) = range_hdr {
            if let Ok(v) = HeaderValue::from_str(r) {
                up_headers.insert(header::RANGE, v);
            }
        }
        if let Some(ref ir) = if_range_hdr {
            if let Ok(v) = HeaderValue::from_str(ir) {
                up_headers.insert(header::IF_RANGE, v);
            }
        }

        let req_method = if method == Method::HEAD {
            reqwest::Method::HEAD
        } else {
            reqwest::Method::GET
        };

        let resp_res = tokio::time::timeout(
            timeout,
            state.http.request(req_method, &link.url).headers(up_headers).send(),
        )
        .await;

        let resp = match resp_res {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                tracing::error!(fid = %fid, "upstream request failed: {e:#}");
                return (StatusCode::BAD_GATEWAY, format!("upstream error: {e}")).into_response();
            }
            Err(_) => {
                tracing::error!(fid = %fid, "upstream connect timeout");
                return (StatusCode::GATEWAY_TIMEOUT, "upstream timeout").into_response();
            }
        };

        let code = resp.status().as_u16();
        if (code == 401 || code == 403) && attempt == 1 {
            tracing::warn!(fid = %fid, status = code, "upstream 401/403, refreshing Quark link and retrying once");
            state
                .push_log("warn", "stream", format!("Upstream {code} for {item_name}, refreshing link"))
                .await;
            state.quark.invalidate_link_if_matches(fid, &link.url).await;
            continue;
        }

        break resp;
    };

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    tracing::info!(item_id = %item_id, method = %method, status = %status, "upstream stream response");
    if status.is_client_error() || status.is_server_error() {
        state
            .push_log("error", "stream", format!("Upstream {status} for {item_name} ({method})"))
            .await;
    }
    let mut out_headers = HeaderMap::new();

    for key in [
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::ETAG,
        header::LAST_MODIFIED,
    ] {
        if let Some(val) = upstream_resp.headers().get(&key) {
            out_headers.insert(key, val.clone());
        }
    }
    if !out_headers.contains_key(header::ACCEPT_RANGES) {
        out_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }

    let ct = upstream_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && *s != "application/octet-stream")
        .map(|s| s.to_string())
        .unwrap_or_else(|| content_type_for_ext(container.unwrap_or("")).to_string());
    if let Ok(v) = HeaderValue::from_str(&ct) {
        out_headers.insert(header::CONTENT_TYPE, v);
    }
    out_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    out_headers.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );

    if method == Method::HEAD {
        drop(permit);
        return (status, out_headers, Body::empty()).into_response();
    }

    let stream_id = new_id();
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    // Store an abort handle for a tiny watcher task that fires cancel_tx when aborted
    let abort_handle = tokio::spawn(async move {
        let _tx = cancel_tx;
        std::future::pending::<()>().await;
    })
    .abort_handle();

    let known_size = file_size
        .or_else(|| {
            out_headers
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split('/').nth(1))
                .and_then(|n| n.parse::<u64>().ok())
        })
        .or_else(|| {
            out_headers
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|n| n.parse::<u64>().ok())
        })
        .unwrap_or(0);
    let (range_start, range_end) = range_hdr
        .as_deref()
        .and_then(|r| (known_size > 0).then(|| chunked::parse_http_range(r, known_size).ok()).flatten())
        .unwrap_or_else(|| (0, known_size.saturating_sub(1)));

    let info = ActiveStreamInfo {
        id: stream_id.clone(),
        fid: fid.to_string(),
        item_id: item_id.to_string(),
        item_name: item_name.to_string(),
        user_id: user_id.to_string(),
        client_ip,
        range: range_hdr,
        file_size: known_size,
        range_start,
        range_end,
        user_agent: client_ua,
        bytes_sent: 0,
        cached_bytes: 0,
        cached_ranges: Vec::new(),
        started_at: now_unix(),
    };
    let is_internal = user_id == "internal-ffmpeg";
    if !is_internal {
        state
            .active_streams
            .write()
            .await
            .insert(stream_id.clone(), (info, Some(abort_handle.clone())));
    }

    let tracked = TrackedStream {
        inner: Box::pin(upstream_resp.bytes_stream()),
        cancel_rx,
        state: state.clone(),
        stream_id,
        abort_handle,
        _permit: permit,
        bytes_sent: 0,
        last_reported: 0,
        track_tx: !is_internal,
    };

    (status, out_headers, Body::from_stream(tracked)).into_response()
}

/// Proxy a Quark transcoded stream (`v2/play`) transparently with Cookie/Referer/UA.
/// Supports HTTP Range, HEAD, retries once on 401/403/412 after refreshing transcode cache,
/// tracks active_streams and updates 24h network speed counters.
#[allow(clippy::too_many_arguments)]
pub async fn stream_quark_transcode(
    state: Arc<AppState>,
    fid: &str,
    resolution: &str,
    item_id: &str,
    item_name: &str,
    user_id: &str,
    client_ip: String,
    req_headers: &HeaderMap,
    method: Method,
) -> Response {
    let settings = state.settings_snapshot().await;
    let sem = state.proxy_semaphore.read().await.clone();
    let Ok(permit) = sem.try_acquire_owned() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "too many concurrent streams").into_response();
    };

    let range_hdr = req_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let if_range_hdr = req_headers
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let client_ua = req_headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let timeout = Duration::from_secs(settings.proxy_connect_timeout_secs.max(5));

    let mut attempt = 0u8;
    let (upstream_resp, tc_size, tc_url) = loop {
        attempt += 1;
        let tc = match state.quark.get_transcode_url(fid, resolution).await {
            Ok(t) => t,
            Err(e) => {
                tracing::error!(fid = %fid, resolution = %resolution, "transcode link fetch failed: {e:#}");
                state
                    .push_log("error", "stream", format!("转码直链获取失败 ({item_name} {resolution}): {e}"))
                    .await;
                return (StatusCode::BAD_GATEWAY, format!("transcode error: {e}")).into_response();
            }
        };
        let is_hls_url = tc
            .url
            .split('?')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .ends_with(".m3u8");
        let qcfg = state.quark.config_snapshot().await;
        let mut up_headers = match QuarkDriver::build_download_headers(&qcfg, &tc.extra_cookies) {
            Ok(h) => h,
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, format!("header error: {e}")).into_response();
            }
        };
        // On 3rd attempt (if Quark CDN still returned 412 with Cookie), try without Cookie
        // (some v2/play auth_key CDN edges reject Cookie headers and only require Referer + UA).
        if attempt >= 3 {
            up_headers.remove(header::COOKIE);
        }
        // Never send Range for HLS playlists: we must fetch and rewrite the entire .m3u8
        if !is_hls_url {
            if let Some(ref r) = range_hdr {
                if let Ok(v) = HeaderValue::from_str(r) {
                    up_headers.insert(header::RANGE, v);
                }
            }
            if let Some(ref ir) = if_range_hdr {
                if let Ok(v) = HeaderValue::from_str(ir) {
                    up_headers.insert(header::IF_RANGE, v);
                }
            }
        }

        let req_method = if method == Method::HEAD {
            reqwest::Method::HEAD
        } else {
            reqwest::Method::GET
        };

        let resp_res = tokio::time::timeout(
            timeout,
            state.http.request(req_method, &tc.url).headers(up_headers).send(),
        )
        .await;

        let resp = match resp_res {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                tracing::error!(fid = %fid, "transcode upstream request failed: {e:#}");
                return (StatusCode::BAD_GATEWAY, format!("upstream error: {e}")).into_response();
            }
            Err(_) => {
                return (StatusCode::GATEWAY_TIMEOUT, "upstream timeout").into_response();
            }
        };

        let code = resp.status().as_u16();
        if (code == 401 || code == 403 || code == 412) && attempt == 1 {
            tracing::warn!(fid = %fid, status = code, "transcode upstream {code}, refreshing v2/play cache");
            state.quark.invalidate_transcode_cache(fid).await;
            continue;
        }
        if (code == 403 || code == 412) && attempt == 2 {
            tracing::warn!(fid = %fid, status = code, "transcode upstream {code} after refresh, retrying without Cookie");
            continue;
        }
        if code >= 400 {
            tracing::warn!(fid = %fid, resolution = %resolution, status = code, attempt, "transcode upstream failed");
        }
        break (resp, tc.size, tc.url);
    };

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let ct = upstream_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && *s != "application/octet-stream")
        .unwrap_or("video/mp4")
        .to_string();
    let is_hls = status.is_success()
        && (ct.to_ascii_lowercase().contains("mpegurl")
            || tc_url
                .split('?')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .ends_with(".m3u8"));

    if is_hls {
        let mut out_headers = HeaderMap::new();
        out_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        if method == Method::HEAD {
            drop(permit);
            return (StatusCode::OK, out_headers, Body::empty()).into_response();
        }
        let body_text = match tokio::time::timeout(timeout, upstream_resp.text()).await {
            Ok(Ok(t)) => t,
            Ok(Err(e)) => {
                return (StatusCode::BAD_GATEWAY, format!("failed to read m3u8: {e}")).into_response();
            }
            Err(_) => {
                return (StatusCode::GATEWAY_TIMEOUT, "upstream m3u8 timeout").into_response();
            }
        };
        let rewritten = rewrite_hls_playlist(&body_text, &tc_url, item_id, resolution);
        let bytes = rewritten.into_bytes();
        state
            .quark_rx_bytes
            .fetch_add(body_text.len() as u64, Ordering::Relaxed);
        state
            .proxy_tx_bytes
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        if let Ok(v) = HeaderValue::from_str(&bytes.len().to_string()) {
            out_headers.insert(header::CONTENT_LENGTH, v);
        }
        drop(permit);
        return (StatusCode::OK, out_headers, Body::from(bytes)).into_response();
    }

    let mut out_headers = HeaderMap::new();
    for key in [
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::ETAG,
        header::LAST_MODIFIED,
    ] {
        if let Some(val) = upstream_resp.headers().get(&key) {
            out_headers.insert(key, val.clone());
        }
    }
    if !out_headers.contains_key(header::ACCEPT_RANGES) {
        out_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }
    if let Ok(v) = HeaderValue::from_str(&ct) {
        out_headers.insert(header::CONTENT_TYPE, v);
    }
    out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    out_headers.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );

    if method == Method::HEAD {
        drop(permit);
        return (status, out_headers, Body::empty()).into_response();
    }

    let known_size = out_headers
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split('/').nth(1))
        .and_then(|n| n.parse::<u64>().ok())
        .or_else(|| (tc_size > 0).then_some(tc_size))
        .or_else(|| {
            out_headers
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|n| n.parse::<u64>().ok())
        })
        .unwrap_or(0);
    let (range_start, range_end) = range_hdr
        .as_deref()
        .and_then(|r| (known_size > 0).then(|| chunked::parse_http_range(r, known_size).ok()).flatten())
        .unwrap_or_else(|| (0, known_size.saturating_sub(1)));

    let stream_id = new_id();
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    let abort_handle = tokio::spawn(async move {
        let _tx = cancel_tx;
        std::future::pending::<()>().await;
    })
    .abort_handle();

    let info = ActiveStreamInfo {
        id: stream_id.clone(),
        fid: fid.to_string(),
        item_id: item_id.to_string(),
        item_name: format!("{} [转码 · {}]", item_name, crate::quark::resolution_label(resolution)),
        user_id: user_id.to_string(),
        client_ip,
        range: range_hdr,
        file_size: known_size,
        range_start,
        range_end,
        user_agent: client_ua,
        bytes_sent: 0,
        cached_bytes: 0,
        cached_ranges: Vec::new(),
        started_at: now_unix(),
    };
    let is_internal = user_id == "internal-ffmpeg";
    if !is_internal {
        state
            .active_streams
            .write()
            .await
            .insert(stream_id.clone(), (info, Some(abort_handle.clone())));
    }

    let tracked = TrackedStream {
        inner: Box::pin(upstream_resp.bytes_stream()),
        cancel_rx,
        state: state.clone(),
        stream_id,
        abort_handle,
        _permit: permit,
        bytes_sent: 0,
        last_reported: 0,
        track_tx: !is_internal,
    };

    (status, out_headers, Body::from_stream(tracked)).into_response()
}

fn rewrite_hls_playlist(body: &str, base_url: &str, item_id: &str, resolution: &str) -> String {
    let base = reqwest::Url::parse(base_url).ok();
    let proxy_prefix = format!("/Videos/{item_id}/tc_seg/{resolution}?seg=");
    let resolve_and_wrap = |raw: &str| -> String {
        let abs = base
            .as_ref()
            .and_then(|b| b.join(raw).ok())
            .map(|u| u.to_string())
            .unwrap_or_else(|| raw.to_string());
        format!("{proxy_prefix}{}", urlencoding::encode(&abs))
    };

    let mut out = String::with_capacity(body.len() * 2);
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            if let Some(pos) = trimmed.find("URI=\"") {
                let start = pos + 5;
                if let Some(end_rel) = trimmed[start..].find('"') {
                    let end = start + end_rel;
                    let orig_uri = &trimmed[start..end];
                    let wrapped = resolve_and_wrap(orig_uri);
                    out.push_str(&trimmed[..start]);
                    out.push_str(&wrapped);
                    out.push_str(&trimmed[end..]);
                    out.push('\n');
                    continue;
                }
            }
            out.push_str(trimmed);
            out.push('\n');
            continue;
        }
        out.push_str(&resolve_and_wrap(trimmed));
        out.push('\n');
    }
    out
}

/// Proxy a single HLS segment (.ts / .m4s / key) referenced by a rewritten Quark `.m3u8` playlist.
/// Validates the segment host against `.quark.cn` (or the current `v2/play` host) to prevent SSRF.
/// Automatically refreshes `v2/play` + `.m3u8` once on 401/403/412 (`auth_key` expiry), and tracks
/// a lightweight `hls:{item_id}:{resolution}` entry in `active_streams`.
#[allow(clippy::too_many_arguments)]
pub async fn stream_quark_transcode_segment(
    state: Arc<AppState>,
    fid: &str,
    item_id: &str,
    item_name: &str,
    resolution: &str,
    seg_url: &str,
    client_ip: String,
    req_headers: &HeaderMap,
    method: Method,
) -> Response {
    let parsed = match reqwest::Url::parse(seg_url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => return (StatusCode::BAD_REQUEST, "invalid segment url").into_response(),
    };
    let seg_host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let allowed_quark = seg_host == "quark.cn" || seg_host.ends_with(".quark.cn");
    if !allowed_quark {
        let matches_tc = state
            .quark
            .get_transcode_url(fid, resolution)
            .await
            .ok()
            .and_then(|tc| reqwest::Url::parse(&tc.url).ok())
            .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case(&seg_host)))
            .unwrap_or(false);
        if !matches_tc {
            return (StatusCode::FORBIDDEN, "disallowed segment host").into_response();
        }
    }

    let settings = state.settings_snapshot().await;
    let timeout = Duration::from_secs(settings.proxy_connect_timeout_secs.max(5));
    let req_method = if method == Method::HEAD {
        reqwest::Method::HEAD
    } else {
        reqwest::Method::GET
    };

    let mut target_url = seg_url.to_string();
    let mut attempt = 0u8;
    let resp = loop {
        attempt += 1;
        let qcfg = state.quark.config_snapshot().await;
        let extra_cookies = state
            .quark
            .get_transcode_url(fid, resolution)
            .await
            .map(|t| t.extra_cookies)
            .unwrap_or_default();
        let mut up_headers = match QuarkDriver::build_download_headers(&qcfg, &extra_cookies) {
            Ok(h) => h,
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, format!("header error: {e}")).into_response();
            }
        };
        if attempt >= 3 {
            up_headers.remove(header::COOKIE);
        }
        if let Some(r) = req_headers.get(header::RANGE) {
            up_headers.insert(header::RANGE, r.clone());
        }
        let r = match tokio::time::timeout(
            timeout,
            state.http.request(req_method.clone(), &target_url).headers(up_headers).send(),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                return (StatusCode::BAD_GATEWAY, format!("segment upstream error: {e}")).into_response();
            }
            Err(_) => {
                return (StatusCode::GATEWAY_TIMEOUT, "segment upstream timeout").into_response();
            }
        };

        let code = r.status().as_u16();
        if (code == 401 || code == 403 || code == 412) && attempt == 1 {
            tracing::warn!(fid = %fid, resolution = %resolution, status = code, "HLS segment {code}, refreshing v2/play & m3u8");
            state.quark.invalidate_transcode_cache(fid).await;
            if let Some(fresh_url) = refresh_hls_segment_url(&state, fid, resolution, &target_url, timeout).await {
                target_url = fresh_url;
                continue;
            }
        }
        if (code == 403 || code == 412) && attempt == 2 {
            continue;
        }
        break r;
    };

    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out_headers = HeaderMap::new();
    for key in [
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::CONTENT_TYPE,
    ] {
        if let Some(val) = resp.headers().get(&key) {
            out_headers.insert(key, val.clone());
        }
    }
    if method == Method::HEAD {
        return (status, out_headers, Body::empty()).into_response();
    }

    let bytes = match tokio::time::timeout(timeout, resp.bytes()).await {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => {
            return (StatusCode::BAD_GATEWAY, format!("segment read error: {e}")).into_response();
        }
        Err(_) => {
            return (StatusCode::GATEWAY_TIMEOUT, "segment read timeout").into_response();
        }
    };
    let n = bytes.len() as u64;
    state.quark_rx_bytes.fetch_add(n, Ordering::Relaxed);
    state.proxy_tx_bytes.fetch_add(n, Ordering::Relaxed);

    // Lightweight active stream tracking for HLS transcode playback
    let hls_key = format!("hls:{item_id}:{resolution}");
    let tc_size = state
        .quark
        .get_transcode_url(fid, resolution)
        .await
        .map(|t| t.size)
        .unwrap_or(0);
    let client_ua = req_headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let now = now_unix();
    {
        let mut guard = state.active_streams.write().await;
        if let Some((info, _)) = guard.get_mut(&hls_key) {
            info.bytes_sent = info.bytes_sent.saturating_add(n);
            info.started_at = now;
            if !client_ip.is_empty() && client_ip != "-" {
                info.client_ip = client_ip;
            }
        } else {
            let info = ActiveStreamInfo {
                id: hls_key.clone(),
                fid: fid.to_string(),
                item_id: item_id.to_string(),
                item_name: format!(
                    "{item_name} [转码 · {} HLS]",
                    crate::quark::resolution_label(resolution)
                ),
                user_id: "hls".to_string(),
                client_ip,
                range: Some("HLS".to_string()),
                file_size: tc_size,
                range_start: 0,
                range_end: tc_size.saturating_sub(1),
                user_agent: client_ua,
                bytes_sent: n,
                cached_bytes: 0,
                cached_ranges: Vec::new(),
                started_at: now,
            };
            guard.insert(hls_key, (info, None));
        }
    }

    (status, out_headers, Body::from(bytes)).into_response()
}

async fn refresh_hls_segment_url(
    state: &Arc<AppState>,
    fid: &str,
    resolution: &str,
    expired_seg_url: &str,
    timeout: Duration,
) -> Option<String> {
    let seg_name = reqwest::Url::parse(expired_seg_url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(|s| s.to_string()))?;
    if seg_name.is_empty() {
        return None;
    }
    let tc = state.quark.get_transcode_url(fid, resolution).await.ok()?;
    let qcfg = state.quark.config_snapshot().await;
    let headers = QuarkDriver::build_download_headers(&qcfg, &tc.extra_cookies).ok()?;
    let resp = tokio::time::timeout(timeout, state.http.get(&tc.url).headers(headers).send())
        .await
        .ok()?
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let playlist = tokio::time::timeout(timeout, resp.text()).await.ok()?.ok()?;
    let base = reqwest::Url::parse(&tc.url).ok()?;
    for line in playlist.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let abs = base.join(trimmed).ok()?;
        if abs.path_segments().and_then(|mut s| s.next_back()) == Some(seg_name.as_str()) {
            return Some(abs.to_string());
        }
    }
    None
}

struct TrackedStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    cancel_rx: tokio::sync::oneshot::Receiver<()>,
    state: Arc<AppState>,
    stream_id: String,
    abort_handle: tokio::task::AbortHandle,
    _permit: OwnedSemaphorePermit,
    bytes_sent: u64,
    last_reported: u64,
    track_tx: bool,
}

impl Stream for TrackedStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Check if admin killed this stream (cancel_rx closed when watcher task aborted)
        if Pin::new(&mut self.cancel_rx).poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                let n = chunk.len() as u64;
                self.bytes_sent += n;
                self.state.quark_rx_bytes.fetch_add(n, Ordering::Relaxed);
                if self.track_tx {
                    self.state.proxy_tx_bytes.fetch_add(n, Ordering::Relaxed);
                    if self.bytes_sent - self.last_reported >= 512 * 1024 {
                        self.last_reported = self.bytes_sent;
                        let total = self.bytes_sent;
                        if let Ok(mut guard) = self.state.active_streams.try_write() {
                            if let Some((info, _)) = guard.get_mut(&self.stream_id) {
                                info.bytes_sent = total;
                            }
                        }
                    }
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(std::io::Error::other(e)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for TrackedStream {
    fn drop(&mut self) {
        self.abort_handle.abort();
        let state = self.state.clone();
        let sid = self.stream_id.clone();
        tokio::spawn(async move {
            state.active_streams.write().await.remove(&sid);
        });
    }
}

/// Real-time HTTP Matroska proxy that copies the original video stream and ALL internal subtitles
/// while transcoding the primary audio track to AAC 2.0 (192kbps) via ffmpeg.
/// Input is pulled via local loopback (`?internal=1`) so Quark auth, link refresh and `ChunkCache`
/// are 100% reused without double-counting `proxy_tx_bytes` or `active_streams`.
#[allow(clippy::too_many_arguments)]
pub async fn stream_audio_transcode(
    state: Arc<AppState>,
    fid: &str,
    item_id: &str,
    item_name: &str,
    file_size: Option<u64>,
    start_secs: f64,
    user_id: &str,
    client_ip: String,
    req_headers: &HeaderMap,
    method: Method,
) -> Response {
    if state.ffmpeg_version.is_none() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "ffmpeg is not installed on server",
        )
            .into_response();
    }

    let mut out_headers = HeaderMap::new();
    out_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("video/x-matroska"),
    );
    out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    out_headers.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    out_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));

    if method == Method::HEAD {
        return (StatusCode::OK, out_headers, Body::empty()).into_response();
    }

    let client_ua = req_headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let existing_aac_idx = probe::probe_and_cache(&state, item_id, false)
        .await
        .ok()
        .and_then(|(ps, _)| probe::preferred_aac_stream_index(&ps));

    let input_url = format!(
        "http://127.0.0.1:{}/Videos/{item_id}/stream?internal=1",
        state.listen_port
    );
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-nostdin");
    if start_secs > 0.0 {
        cmd.arg("-ss").arg(format!("{start_secs:.3}"));
    }
    cmd.arg("-i").arg(&input_url);

    let mode_label = if let Some(aac_idx) = existing_aac_idx {
        // Source already has an AAC track: lossless remux with AAC promoted to default (near-zero CPU)
        let a_map = format!("0:{aac_idx}");
        tracing::info!(item_id = %item_id, aac_stream_index = aac_idx, "AAC track found; using lossless -c copy remux");
        cmd.args([
            "-map", "0:v:0",
            "-map", &a_map,
            "-map", "0:s?",
            "-c", "copy",
            "-disposition:a:0", "default",
            "-f", "matroska",
            "pipe:1",
        ]);
        "AAC 无损换序"
    } else {
        // No AAC track found: copy video & subtitles, transcode primary audio to AAC 2.0
        cmd.args([
            "-map", "0:v:0",
            "-map", "0:a:0?",
            "-map", "0:s?",
            "-c:v", "copy",
            "-c:a", "aac",
            "-ac", "2",
            "-b:a", "192k",
            "-c:s", "copy",
            "-f", "matroska",
            "pipe:1",
        ]);
        "AAC 音轨转码"
    };

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(item_id = %item_id, "failed to spawn ffmpeg: {e}");
            state
                .push_log("error", "stream", format!("ffmpeg 启动失败 ({item_name}): {e}"))
                .await;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to spawn ffmpeg: {e}"),
            )
                .into_response();
        }
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.start_kill();
        return (StatusCode::INTERNAL_SERVER_ERROR, "ffmpeg stdout unavailable").into_response();
    };
    if let Some(stderr) = child.stderr.take() {
        let st = state.clone();
        let name = item_name.to_string();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = Vec::new();
            let mut s = stderr;
            let _ = s.read_to_end(&mut buf).await;
            let msg = String::from_utf8_lossy(&buf).trim().to_string();
            if !msg.is_empty() {
                tracing::warn!(item = %name, "ffmpeg stderr: {msg}");
                st.push_log("warn", "stream", format!("ffmpeg ({name}): {msg}"))
                    .await;
            }
        });
    }

    let stream_id = new_id();
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    let abort_handle = tokio::spawn(async move {
        let _tx = cancel_tx;
        std::future::pending::<()>().await;
    })
    .abort_handle();

    let known_size = file_size.unwrap_or(0);
    let info = ActiveStreamInfo {
        id: stream_id.clone(),
        fid: fid.to_string(),
        item_id: item_id.to_string(),
        item_name: format!("{item_name} [{mode_label}]"),
        user_id: user_id.to_string(),
        client_ip,
        range: if start_secs > 0.0 {
            Some(format!("seek={start_secs:.1}s"))
        } else {
            None
        },
        file_size: known_size,
        range_start: 0,
        range_end: known_size.saturating_sub(1),
        user_agent: client_ua,
        bytes_sent: 0,
        cached_bytes: 0,
        cached_ranges: Vec::new(),
        started_at: now_unix(),
    };
    state
        .active_streams
        .write()
        .await
        .insert(stream_id.clone(), (info, Some(abort_handle.clone())));

    let tracked = FfmpegTrackedStream {
        stdout: Some(stdout),
        buf: vec![0u8; 64 * 1024],
        child,
        cancel_rx,
        state,
        stream_id,
        abort_handle,
        bytes_sent: 0,
        last_reported: 0,
    };

    (StatusCode::OK, out_headers, Body::from_stream(tracked)).into_response()
}

struct FfmpegTrackedStream {
    stdout: Option<tokio::process::ChildStdout>,
    buf: Vec<u8>,
    child: tokio::process::Child,
    cancel_rx: tokio::sync::oneshot::Receiver<()>,
    state: Arc<AppState>,
    stream_id: String,
    abort_handle: tokio::task::AbortHandle,
    bytes_sent: u64,
    last_reported: u64,
}

impl Stream for FfmpegTrackedStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if Pin::new(&mut self.cancel_rx).poll(cx).is_ready() {
            let _ = self.child.start_kill();
            return Poll::Ready(None);
        }
        let this = &mut *self;
        let Some(stdout) = this.stdout.as_mut() else {
            return Poll::Ready(None);
        };
        let mut read_buf = tokio::io::ReadBuf::new(&mut this.buf);
        match tokio::io::AsyncRead::poll_read(Pin::new(stdout), cx, &mut read_buf) {
            Poll::Ready(Ok(())) => {
                let filled = read_buf.filled();
                if filled.is_empty() {
                    return Poll::Ready(None);
                }
                let n = filled.len() as u64;
                let chunk = Bytes::copy_from_slice(filled);
                this.bytes_sent += n;
                this.state.proxy_tx_bytes.fetch_add(n, Ordering::Relaxed);
                if this.bytes_sent - this.last_reported >= 512 * 1024 {
                    this.last_reported = this.bytes_sent;
                    let total = this.bytes_sent;
                    if let Ok(mut guard) = this.state.active_streams.try_write() {
                        if let Some((info, _)) = guard.get_mut(&this.stream_id) {
                            info.bytes_sent = total;
                        }
                    }
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Some(Err(e))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for FfmpegTrackedStream {
    fn drop(&mut self) {
        self.abort_handle.abort();
        let _ = self.child.start_kill();
        let state = self.state.clone();
        let sid = self.stream_id.clone();
        tokio::spawn(async move {
            state.active_streams.write().await.remove(&sid);
        });
    }
}
