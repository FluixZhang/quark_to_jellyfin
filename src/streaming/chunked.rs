use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::bail;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt};
use serde::Serialize;
use tokio::sync::{mpsc, Notify, RwLock};
use tokio::task::JoinHandle;

use crate::quark::QuarkDriver;
use crate::state::{ActiveStreamInfo, AppState};
use crate::util::{content_type_for_ext, new_id, now_unix};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChunkKey {
    pub fid: String,
    pub chunk_size: u64,
    pub index: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChunkCacheStats {
    pub entries: usize,
    pub used_bytes: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub hit_rate: f64,
}

struct CacheInner {
    map: HashMap<ChunkKey, (Bytes, u64)>,
    used_bytes: usize,
}

pub struct ChunkCache {
    inner: RwLock<CacheInner>,
    inflight: std::sync::Mutex<HashMap<ChunkKey, Arc<Notify>>>,
    max_bytes: AtomicUsize,
    tick: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl ChunkCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: RwLock::new(CacheInner {
                map: HashMap::new(),
                used_bytes: 0,
            }),
            inflight: std::sync::Mutex::new(HashMap::new()),
            max_bytes: AtomicUsize::new(max_bytes),
            tick: AtomicU64::new(1),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub async fn set_max_bytes(&self, max_bytes: usize) {
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
        let mut inner = self.inner.write().await;
        Self::evict_to(&mut inner, max_bytes);
    }

    pub async fn clear(&self) {
        let mut inner = self.inner.write().await;
        inner.map.clear();
        inner.used_bytes = 0;
        self.hits.store(0, Ordering::Relaxed);
        self.misses.store(0, Ordering::Relaxed);
    }

    pub async fn try_get(&self, key: &ChunkKey) -> Option<Bytes> {
        let data = {
            let guard = self.inner.read().await;
            guard.map.get(key).map(|(b, _)| b.clone())
        };
        if let Some(bytes) = data {
            let t = self.tick.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut guard) = self.inner.try_write() {
                if let Some((_, ts)) = guard.map.get_mut(key) {
                    *ts = t;
                }
            }
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(bytes);
        }
        None
    }

    pub async fn insert(&self, key: ChunkKey, data: Bytes) {
        let max = self.max_bytes.load(Ordering::Relaxed);
        if max == 0 || data.len() > max {
            return;
        }
        let t = self.tick.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.inner.write().await;
        if let Some((old, _)) = inner.map.remove(&key) {
            inner.used_bytes = inner.used_bytes.saturating_sub(old.len());
        }
        Self::evict_to(&mut inner, max.saturating_sub(data.len()));
        inner.used_bytes += data.len();
        inner.map.insert(key, (data, t));
    }

    fn evict_to(inner: &mut CacheInner, target_bytes: usize) {
        while inner.used_bytes > target_bytes && !inner.map.is_empty() {
            let Some(oldest) = inner
                .map
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((old, _)) = inner.map.remove(&oldest) {
                inner.used_bytes = inner.used_bytes.saturating_sub(old.len());
            }
        }
    }

    /// Singleflight get-or-fetch so concurrent streams/probes don't duplicate downloads of the same chunk.
    pub async fn get_or_fetch<F, Fut>(&self, key: ChunkKey, fetch: F) -> anyhow::Result<Bytes>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<Bytes>>,
    {
        if let Some(hit) = self.try_get(&key).await {
            return Ok(hit);
        }

        loop {
            let existing = {
                let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(n) = map.get(&key) {
                    Some(n.clone())
                } else {
                    map.insert(key.clone(), Arc::new(Notify::new()));
                    None
                }
            };
            if let Some(notify) = existing {
                notify.notified().await;
                if let Some(hit) = self.try_get(&key).await {
                    return Ok(hit);
                }
                continue;
            }
            break;
        }

        // Guard ensures waiters are always woken even if this task is aborted mid-fetch.
        struct InflightGuard<'a> {
            inflight: &'a std::sync::Mutex<HashMap<ChunkKey, Arc<Notify>>>,
            key: Option<ChunkKey>,
        }
        impl Drop for InflightGuard<'_> {
            fn drop(&mut self) {
                if let Some(k) = self.key.take() {
                    let notify = self.inflight.lock().unwrap_or_else(|e| e.into_inner()).remove(&k);
                    if let Some(n) = notify {
                        n.notify_waiters();
                    }
                }
            }
        }
        let mut guard = InflightGuard {
            inflight: &self.inflight,
            key: Some(key.clone()),
        };

        self.misses.fetch_add(1, Ordering::Relaxed);
        let res = fetch().await;

        if let Ok(ref data) = res {
            self.insert(key, data.clone()).await;
        }
        if let Some(k) = guard.key.take() {
            let notify = self.inflight.lock().unwrap_or_else(|e| e.into_inner()).remove(&k);
            if let Some(n) = notify {
                n.notify_waiters();
            }
        }
        res
    }

    /// Return merged half-open byte intervals `[start, end)` cached for `fid` plus total cached bytes.
    pub async fn cached_ranges_for_fid(&self, fid: &str) -> (u64, Vec<[u64; 2]>) {
        if fid.is_empty() {
            return (0, Vec::new());
        }
        let mut raw: Vec<[u64; 2]> = {
            let guard = self.inner.read().await;
            guard
                .map
                .iter()
                .filter(|(k, _)| k.fid == fid)
                .map(|(k, (b, _))| {
                    let s = k.index * k.chunk_size;
                    [s, s + b.len() as u64]
                })
                .collect()
        };
        if raw.is_empty() {
            return (0, Vec::new());
        }
        raw.sort_unstable_by_key(|r| r[0]);
        let mut merged: Vec<[u64; 2]> = Vec::with_capacity(raw.len());
        for [s, e] in raw {
            if let Some(last) = merged.last_mut() {
                if s <= last[1] {
                    if e > last[1] {
                        last[1] = e;
                    }
                    continue;
                }
            }
            merged.push([s, e]);
        }
        let total = merged.iter().map(|[s, e]| e.saturating_sub(*s)).sum();
        (total, merged)
    }

    pub async fn stats(&self) -> ChunkCacheStats {
        let guard = self.inner.read().await;
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits + misses;
        ChunkCacheStats {
            entries: guard.map.len(),
            used_bytes: guard.used_bytes,
            max_bytes: self.max_bytes.load(Ordering::Relaxed),
            hits,
            misses,
            hit_rate: if total == 0 {
                0.0
            } else {
                (hits as f64) / (total as f64)
            },
        }
    }
}

/// Parse single HTTP Range header against `file_size`. Returns `Ok((start, end))` inclusive.
pub fn parse_http_range(raw: &str, file_size: u64) -> Result<(u64, u64), ()> {
    if file_size == 0 {
        return Err(());
    }
    let s = raw.trim();
    let rest = s.strip_prefix("bytes=").ok_or(())?;
    // Ignore multi-range requests (caller will fall back or handle first)
    let part = rest.split(',').next().ok_or(())?.trim();
    let (a, b) = part.split_once('-').ok_or(())?;
    let a = a.trim();
    let b = b.trim();
    if a.is_empty() {
        // Suffix range: bytes=-500
        let suffix: u64 = b.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = file_size.saturating_sub(suffix);
        Ok((start, file_size - 1))
    } else {
        let start: u64 = a.parse().map_err(|_| ())?;
        if start >= file_size {
            return Err(());
        }
        let end = if b.is_empty() {
            file_size - 1
        } else {
            let e: u64 = b.parse().map_err(|_| ())?;
            if e < start {
                return Err(());
            }
            e.min(file_size - 1)
        };
        Ok((start, end))
    }
}

/// Compute the byte range within a received piece (starting at `piece_start` in file coordinates)
/// that overlaps the inclusive requested range `[req_start, req_end]`.
fn slice_overlap(
    piece_start: u64,
    piece_len: usize,
    req_start: u64,
    req_end: u64,
) -> Option<(usize, usize)> {
    if piece_len == 0 || req_start > req_end {
        return None;
    }
    let piece_end = piece_start + piece_len as u64 - 1;
    let ov_start = piece_start.max(req_start);
    let ov_end = piece_end.min(req_end);
    if ov_start > ov_end {
        return None;
    }
    let s = (ov_start - piece_start) as usize;
    let e = (ov_end - piece_start) as usize + 1;
    Some((s, e))
}

struct StreamTap {
    tx: mpsc::Sender<Bytes>,
    req_start: u64,
    req_end: u64,
}

async fn fetch_chunk_with_retry(
    state: Arc<AppState>,
    fid: String,
    start: u64,
    end: u64,
    timeout: Duration,
    mut tap: Option<StreamTap>,
) -> anyhow::Result<Bytes> {
    let expected_len = (end - start + 1) as usize;
    let idle_timeout = timeout.max(Duration::from_secs(15));
    let mut buf = BytesMut::with_capacity(expected_len.min(16 * 1024 * 1024));
    let mut last_err = anyhow::anyhow!("unknown error");
    let mut consecutive_failures = 0u8;
    let mut total_attempts = 0u8;

    while consecutive_failures < 3 && total_attempts < 8 {
        total_attempts += 1;
        let cur_start = start + buf.len() as u64;
        if cur_start > end {
            return Ok(buf.freeze());
        }
        let range_val = format!("bytes={cur_start}-{end}");

        let link = match state.quark.get_download_link(&fid).await {
            Ok(l) => l,
            Err(e) => {
                last_err = e;
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(200 * consecutive_failures as u64)).await;
                continue;
            }
        };
        let qcfg = state.quark.config_snapshot().await;
        let mut headers = QuarkDriver::build_download_headers(&qcfg, &link.extra_cookies)?;
        headers.insert(header::RANGE, HeaderValue::from_str(&range_val)?);

        let sem = state.proxy_semaphore.read().await.clone();
        let Ok(_permit) = sem.acquire_owned().await else {
            bail!("proxy semaphore closed");
        };

        let resp_res = tokio::time::timeout(
            timeout,
            state.http.get(&link.url).headers(headers).send(),
        )
        .await;

        let resp = match resp_res {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                last_err = e.into();
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(250 * consecutive_failures as u64)).await;
                continue;
            }
            Err(_) => {
                last_err = anyhow::anyhow!("chunk connect timeout ({range_val})");
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(250 * consecutive_failures as u64)).await;
                continue;
            }
        };

        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            tracing::warn!(fid = %fid, range = %range_val, attempt = total_attempts, "chunk got {code}, refreshing Quark link");
            state.quark.invalidate_link_if_matches(&fid, &link.url).await;
            last_err = anyhow::anyhow!("upstream {code}");
            consecutive_failures += 1;
            continue;
        }
        if code != 200 && code != 206 {
            last_err = anyhow::anyhow!("upstream HTTP {code} for {range_val}");
            if code >= 500 || code == 429 {
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(300 * consecutive_failures as u64)).await;
                continue;
            }
            return Err(last_err);
        }

        // If upstream ignored Range and returned 200, read & slice (only safe when nothing was tapped yet)
        if code == 200 {
            if !buf.is_empty() {
                return Err(anyhow::anyhow!("upstream ignored Range (HTTP 200) on resume"));
            }
            let read_timeout = Duration::from_secs(idle_timeout.as_secs() * 6);
            match tokio::time::timeout(read_timeout, resp.bytes()).await {
                Ok(Ok(bytes)) => {
                    state
                        .quark_rx_bytes
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    let s = start as usize;
                    let e = (end as usize + 1).min(bytes.len());
                    if s <= e {
                        return Ok(bytes.slice(s..e));
                    }
                    return Ok(bytes);
                }
                Ok(Err(e)) => {
                    last_err = e.into();
                    consecutive_failures += 1;
                    tokio::time::sleep(Duration::from_millis(250 * consecutive_failures as u64)).await;
                    continue;
                }
                Err(_) => {
                    last_err = anyhow::anyhow!("chunk read timeout ({range_val})");
                    consecutive_failures += 1;
                    tokio::time::sleep(Duration::from_millis(250 * consecutive_failures as u64)).await;
                    continue;
                }
            }
        }

        // Stream 206 response with per-read idle timeout so slow active connections are never killed
        // mid-chunk, and optionally forward head-chunk bytes immediately to eliminate TTFB blocking.
        let mut body_stream = resp.bytes_stream();
        let before_len = buf.len();
        let mut stream_err: Option<anyhow::Error> = None;

        while buf.len() < expected_len {
            match tokio::time::timeout(idle_timeout, body_stream.next()).await {
                Ok(Some(Ok(mut piece))) => {
                    if piece.is_empty() {
                        continue;
                    }
                    state
                        .quark_rx_bytes
                        .fetch_add(piece.len() as u64, Ordering::Relaxed);
                    let remain = expected_len - buf.len();
                    if piece.len() > remain {
                        piece = piece.slice(..remain);
                    }
                    let piece_file_start = start + buf.len() as u64;
                    buf.extend_from_slice(&piece);

                    let mut drop_tap = false;
                    if let Some(ref t) = tap {
                        if let Some((s, e)) = slice_overlap(piece_file_start, piece.len(), t.req_start, t.req_end) {
                            if t.tx.send(piece.slice(s..e)).await.is_err() {
                                // Receiver closed (client disconnected); stop tapping and let abort handle finish.
                                drop_tap = true;
                            }
                        }
                    }
                    if drop_tap {
                        tap = None;
                    }
                }
                Ok(Some(Err(e))) => {
                    stream_err = Some(e.into());
                    break;
                }
                Ok(None) => {
                    if buf.len() < expected_len {
                        stream_err = Some(anyhow::anyhow!(
                            "unexpected EOF in chunk ({range_val}): got {}/{expected_len}",
                            buf.len()
                        ));
                    }
                    break;
                }
                Err(_) => {
                    stream_err = Some(anyhow::anyhow!(
                        "chunk idle timeout ({range_val}, no data for {}s)",
                        idle_timeout.as_secs()
                    ));
                    break;
                }
            }
        }

        if let Some(e) = stream_err {
            last_err = e;
            let gained = buf.len() - before_len;
            if gained >= 64 * 1024 {
                // Made real forward progress; reset consecutive failure counter and resume from cur_start.
                consecutive_failures = 0;
            } else {
                consecutive_failures += 1;
            }
            tokio::time::sleep(Duration::from_millis(250 * consecutive_failures.max(1) as u64)).await;
            continue;
        }

        return Ok(buf.freeze());
    }
    Err(last_err)
}

#[allow(clippy::too_many_arguments)]
pub async fn serve_chunked(
    state: Arc<AppState>,
    fid: &str,
    item_id: &str,
    item_name: &str,
    container: Option<&str>,
    file_size: u64,
    user_id: &str,
    client_ip: String,
    range_hdr: Option<&str>,
    client_ua: String,
    is_partial: bool,
    start: u64,
    end: u64,
    chunk_size: u64,
    concurrency: usize,
    timeout: Duration,
) -> Response {
    let content_len = end - start + 1;
    let mut out_headers = HeaderMap::new();
    out_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    out_headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&content_len.to_string()).unwrap(),
    );
    out_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type_for_ext(container.unwrap_or(""))),
    );
    out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    out_headers.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    if is_partial {
        out_headers.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{file_size}")).unwrap(),
        );
    }

    let status = if is_partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    let stream_id = new_id();

    let is_internal = user_id == "internal-ffmpeg";
    let rate_limit_bps: u64 = if is_internal {
        0
    } else {
        state.settings_snapshot().await.proxy_rate_limit_mbps * 1024 * 1024
    };
    let prod_state = state.clone();
    let prod_fid = fid.to_string();
    let prod_stream_id = stream_id.clone();
    let prod_item_name = item_name.to_string();
    let first_chunk = start / chunk_size;
    let last_chunk = end / chunk_size;
    let window = concurrency.max(1);

    let producer = tokio::spawn(async move {
        struct AbortHandleGuard<T>(Option<JoinHandle<T>>);
        impl<T> Drop for AbortHandleGuard<T> {
            fn drop(&mut self) {
                if let Some(h) = self.0.take() {
                    h.abort();
                }
            }
        }

        let mut inflight: VecDeque<(
            u64,
            AbortHandleGuard<anyhow::Result<Bytes>>,
            Option<mpsc::Receiver<Bytes>>,
        )> = VecDeque::new();
        let mut next_spawn = first_chunk;
        let mut total_sent = 0u64;
        let mut last_reported = 0u64;
        let pace_start = std::time::Instant::now();
        // Allow a 4 MB initial burst for instant playback start before applying pacing
        const BURST_BYTES: u64 = 4 * 1024 * 1024;
        let pace = |sent: u64| async move {
            if rate_limit_bps > 0 && sent > BURST_BYTES {
                let expected = Duration::from_secs_f64((sent - BURST_BYTES) as f64 / rate_limit_bps as f64);
                let elapsed = pace_start.elapsed();
                if expected > elapsed {
                    tokio::time::sleep(expected - elapsed).await;
                }
            }
        };

        let spawn_one = |idx: u64, with_tap: bool| {
            let st = prod_state.clone();
            let f = prod_fid.clone();
            let c_start = idx * chunk_size;
            let c_end = ((idx + 1) * chunk_size - 1).min(file_size - 1);
            let key = ChunkKey {
                fid: f.clone(),
                chunk_size,
                index: idx,
            };
            let (tap, tap_rx) = if with_tap {
                let (ttx, trx) = mpsc::channel::<Bytes>(64);
                (
                    Some(StreamTap {
                        tx: ttx,
                        req_start: start,
                        req_end: end,
                    }),
                    Some(trx),
                )
            } else {
                (None, None)
            };
            let guard = AbortHandleGuard(Some(tokio::spawn(async move {
                st.chunk_cache
                    .get_or_fetch(key, || {
                        fetch_chunk_with_retry(st.clone(), f, c_start, c_end, timeout, tap)
                    })
                    .await
            })));
            (guard, tap_rx)
        };

        // Prime sliding window; stream-through the head chunk for immediate first-byte delivery.
        while next_spawn <= last_chunk && inflight.len() < window {
            let is_head = next_spawn == first_chunk;
            let (guard, tap_rx) = spawn_one(next_spawn, is_head);
            inflight.push_back((next_spawn, guard, tap_rx));
            next_spawn += 1;
        }

        while let Some((idx, mut handle_guard, tap_rx)) = inflight.pop_front() {
            if tx.is_closed() {
                drop(handle_guard);
                break;
            }
            // Refill window immediately
            while next_spawn <= last_chunk && inflight.len() < window {
                let (guard, rx_opt) = spawn_one(next_spawn, false);
                inflight.push_back((next_spawn, guard, rx_opt));
                next_spawn += 1;
            }

            // If this is the head chunk and it was a cache miss (not coalesced), forward incoming
            // network bytes immediately instead of waiting for the full chunk to finish.
            let mut already_streamed = 0usize;
            let mut client_closed = false;
            if let Some(mut head_rx) = tap_rx {
                loop {
                    let next_piece = tokio::select! {
                        biased;
                        _ = tx.closed() => {
                            client_closed = true;
                            None
                        }
                        p = head_rx.recv() => p,
                    };
                    let Some(piece) = next_piece else {
                        break;
                    };
                    let n = piece.len();
                    if tx.send(Ok(piece)).await.is_err() {
                        client_closed = true;
                        break;
                    }
                    already_streamed += n;
                    total_sent += n as u64;
                    if !is_internal {
                        prod_state
                            .proxy_tx_bytes
                            .fetch_add(n as u64, Ordering::Relaxed);
                        if total_sent - last_reported >= 256 * 1024 {
                            last_reported = total_sent;
                            if let Ok(mut guard) = prod_state.active_streams.try_write() {
                                if let Some((info, _)) = guard.get_mut(&prod_stream_id) {
                                    info.bytes_sent = total_sent;
                                }
                            }
                        }
                        pace(total_sent).await;
                    }
                }
                if client_closed {
                    drop(handle_guard);
                    break;
                }
            }

            let chunk_bytes = match handle_guard.0.as_mut().unwrap().await {
                Ok(Ok(b)) => b,
                Ok(Err(e)) => {
                    tracing::error!(fid = %prod_fid, chunk = idx, "chunk fetch failed: {e:#}");
                    prod_state
                        .push_log("error", "stream", format!("分片 #{idx} 拉取失败 ({prod_item_name}): {e}"))
                        .await;
                    let _ = tx.send(Err(std::io::Error::other(e))).await;
                    break;
                }
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other(e))).await;
                    break;
                }
            };

            let c_start = idx * chunk_size;
            let slice_start = start.saturating_sub(c_start) as usize + already_streamed;
            let slice_end = ((end - c_start) as usize + 1).min(chunk_bytes.len());
            if slice_start >= slice_end {
                // Head chunk was already fully streamed via tap.
                if already_streamed > 0 {
                    continue;
                }
                break;
            }
            let payload = chunk_bytes.slice(slice_start..slice_end);

            // Yield in 256 KB sub-slices so Hyper flushes smoothly without huge bursts
            let sub_size = 256 * 1024;
            let mut off = 0usize;
            let mut closed = false;
            while off < payload.len() {
                let take = (off + sub_size).min(payload.len());
                let piece = payload.slice(off..take);
                let n = piece.len() as u64;
                if tx.send(Ok(piece)).await.is_err() {
                    closed = true;
                    break;
                }
                off = take;
                total_sent += n;
                if !is_internal {
                    prod_state.proxy_tx_bytes.fetch_add(n, Ordering::Relaxed);
                    if total_sent - last_reported >= 512 * 1024 {
                        last_reported = total_sent;
                        if let Ok(mut guard) = prod_state.active_streams.try_write() {
                            if let Some((info, _)) = guard.get_mut(&prod_stream_id) {
                                info.bytes_sent = total_sent;
                            }
                        }
                    }
                    pace(total_sent).await;
                }
            }
            if closed {
                break;
            }
        }

        // Remaining prefetched chunks in `inflight` are aborted automatically on drop.
        drop(inflight);
    });

    let abort_handle = producer.abort_handle();
    let info = ActiveStreamInfo {
        id: stream_id.clone(),
        fid: fid.to_string(),
        item_id: item_id.to_string(),
        item_name: item_name.to_string(),
        user_id: user_id.to_string(),
        client_ip,
        range: range_hdr.map(|s| s.to_string()),
        file_size,
        range_start: start,
        range_end: end,
        user_agent: client_ua,
        bytes_sent: 0,
        cached_bytes: 0,
        cached_ranges: Vec::new(),
        started_at: now_unix(),
    };
    if !is_internal {
        state
            .active_streams
            .write()
            .await
            .insert(stream_id.clone(), (info, Some(abort_handle.clone())));
    }

    let stream = ChannelStream {
        rx,
        state,
        stream_id,
        abort_handle,
    };

    (status, out_headers, Body::from_stream(stream)).into_response()
}

struct ChannelStream {
    rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
    state: Arc<AppState>,
    stream_id: String,
    abort_handle: tokio::task::AbortHandle,
}

impl Stream for ChannelStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for ChannelStream {
    fn drop(&mut self) {
        self.rx.close();
        self.abort_handle.abort();
        let state = self.state.clone();
        let sid = self.stream_id.clone();
        tokio::spawn(async move {
            state.active_streams.write().await.remove(&sid);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ranges_correctly() {
        assert_eq!(parse_http_range("bytes=0-", 1000), Ok((0, 999)));
        assert_eq!(parse_http_range("bytes=100-199", 1000), Ok((100, 199)));
        assert_eq!(parse_http_range("bytes=900-5000", 1000), Ok((900, 999)));
        assert_eq!(parse_http_range("bytes=-100", 1000), Ok((900, 999)));
        assert_eq!(parse_http_range("bytes=1000-", 1000), Err(()));
        assert_eq!(parse_http_range("bytes=200-100", 1000), Err(()));
    }

    #[test]
    fn computes_slice_overlap_correctly() {
        assert_eq!(slice_overlap(0, 100, 0, 99), Some((0, 100)));
        assert_eq!(slice_overlap(0, 100, 20, 49), Some((20, 50)));
        assert_eq!(slice_overlap(100, 100, 150, 500), Some((50, 100)));
        assert_eq!(slice_overlap(100, 100, 0, 149), Some((0, 50)));
        assert_eq!(slice_overlap(0, 50, 50, 100), None);
        assert_eq!(slice_overlap(100, 50, 0, 99), None);
        assert_eq!(slice_overlap(100, 0, 0, 200), None);
    }
}
