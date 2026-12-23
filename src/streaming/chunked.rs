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
use crate::util::{content_type_for_ext, now_unix};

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

const HOT_RANGE_LEN: u64 = 4 * 1024 * 1024;
const HOT_PREFETCH_THRESHOLD: u64 = 1024 * 1024;
const MAX_HOT_RANGES: usize = 12;

struct HotRangeState {
    data: Vec<u8>,
    done: bool,
    err: Option<String>,
}

/// Detached 2 MB read-ahead buffer keyed by exact seek origin `[start ..= target_end]`.
/// Solves non-interleaved MP4/MKV ping-pong seeks (e.g. alternating 20 KB video reads at 9 MB
/// and 1 KB audio reads at 2.74 GB): the background task finishes filling the 2 MB window even
/// after the client closes the HTTP connection, turning hundreds of subsequent 350ms Quark RTTs
/// into 0.05ms RAM cache hits.
pub struct HotRange {
    pub fid: String,
    pub start: u64,
    pub target_end: u64,
    state: std::sync::Mutex<HotRangeState>,
    notify: Notify,
    last_hit: AtomicU64,
}

impl HotRange {
    fn new(fid: String, start: u64, target_end: u64, tick: u64) -> Self {
        let cap = (target_end.saturating_sub(start) + 1).min(HOT_RANGE_LEN) as usize;
        Self {
            fid,
            start,
            target_end,
            state: std::sync::Mutex::new(HotRangeState {
                data: Vec::with_capacity(cap.min(256 * 1024)),
                done: false,
                err: None,
            }),
            notify: Notify::new(),
            last_hit: AtomicU64::new(tick),
        }
    }

    fn append(&self, slice: &[u8]) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.data.extend_from_slice(slice);
        drop(g);
        self.notify.notify_waiters();
    }

    fn finish_ok(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.done = true;
        drop(g);
        self.notify.notify_waiters();
    }

    fn finish_err(&self, msg: String) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.done = true;
        g.err = Some(msg);
        drop(g);
        self.notify.notify_waiters();
    }

    /// Read available slice starting at file coordinate `pos` (blocking until bytes arrive or done).
    async fn read_at(&self, pos: u64, max_len: usize) -> Result<Option<Bytes>, String> {
        if pos < self.start || pos > self.target_end {
            return Ok(None);
        }
        let rel = (pos - self.start) as usize;
        loop {
            let notified = self.notify.notified();
            {
                let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if rel < g.data.len() {
                    let end = (rel + max_len).min(g.data.len());
                    return Ok(Some(Bytes::copy_from_slice(&g.data[rel..end])));
                }
                if g.done {
                    if let Some(ref e) = g.err {
                        return Err(e.clone());
                    }
                    return Ok(None);
                }
            }
            notified.await;
        }
    }

    fn try_read_exact_now(&self, start: u64, end: u64) -> Option<Bytes> {
        if start < self.start || end > self.target_end || start > end {
            return None;
        }
        let rel_s = (start - self.start) as usize;
        let rel_e = (end - self.start) as usize + 1;
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if rel_e <= g.data.len() {
            Some(Bytes::copy_from_slice(&g.data[rel_s..rel_e]))
        } else {
            None
        }
    }
}

struct CacheInner {
    map: HashMap<ChunkKey, (Bytes, u64)>,
    used_bytes: usize,
}

pub struct ChunkCache {
    inner: RwLock<CacheInner>,
    inflight: std::sync::Mutex<HashMap<ChunkKey, Arc<Notify>>>,
    hot_ranges: std::sync::Mutex<Vec<Arc<HotRange>>>,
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
            hot_ranges: std::sync::Mutex::new(Vec::new()),
            max_bytes: AtomicUsize::new(max_bytes),
            tick: AtomicU64::new(1),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn try_get_hot_slice(&self, fid: &str, start: u64, end: u64) -> Option<Bytes> {
        let guard = self.hot_ranges.lock().unwrap_or_else(|e| e.into_inner());
        for hr in guard.iter() {
            if hr.fid == fid {
                if let Some(bytes) = hr.try_read_exact_now(start, end) {
                    let t = self.tick.fetch_add(1, Ordering::Relaxed);
                    hr.last_hit.store(t, Ordering::Relaxed);
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    return Some(bytes);
                }
            }
        }
        None
    }

    /// Find an existing healthy `HotRange` covering `pos`, or register a new detached `HotRange`
    /// covering `[pos ..= target_end]` and return `(range, is_new)`.
    fn get_or_register_hot(
        &self,
        fid: &str,
        pos: u64,
        target_end: u64,
    ) -> (Arc<HotRange>, bool) {
        let t = self.tick.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.hot_ranges.lock().unwrap_or_else(|e| e.into_inner());
        // Prune errored entries
        guard.retain(|hr| {
            let g = hr.state.lock().unwrap_or_else(|e| e.into_inner());
            g.err.is_none()
        });
        // Prefer an existing range that already covers `pos` with the most remaining bytes
        let mut best: Option<Arc<HotRange>> = None;
        for hr in guard.iter() {
            if hr.fid == fid && hr.start <= pos && pos <= hr.target_end {
                if best.as_ref().is_none_or(|b| hr.target_end > b.target_end) {
                    best = Some(hr.clone());
                }
            }
        }
        if let Some(hr) = best {
            hr.last_hit.store(t, Ordering::Relaxed);
            self.hits.fetch_add(1, Ordering::Relaxed);
            return (hr, false);
        }

        // Evict LRU if at capacity
        while guard.len() >= MAX_HOT_RANGES {
            if let Some((idx, _)) = guard
                .iter()
                .enumerate()
                .min_by_key(|(_, hr)| hr.last_hit.load(Ordering::Relaxed))
            {
                guard.remove(idx);
            } else {
                break;
            }
        }

        let hr = Arc::new(HotRange::new(fid.to_string(), pos, target_end, t));
        guard.push(hr.clone());
        self.misses.fetch_add(1, Ordering::Relaxed);
        (hr, true)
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
        self.hot_ranges
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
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

    /// Return merged half-open byte intervals `[start, end)` cached for `fid` plus total cached bytes
    /// (combining both aligned `ChunkCache` blocks and detached `HotRange` read-ahead buffers).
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
        {
            let hguard = self.hot_ranges.lock().unwrap_or_else(|e| e.into_inner());
            for hr in hguard.iter() {
                if hr.fid == fid {
                    let len = hr
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .data
                        .len() as u64;
                    if len > 0 {
                        raw.push([hr.start, hr.start + len]);
                    }
                }
            }
        }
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
        let (chunk_entries, chunk_bytes) = {
            let guard = self.inner.read().await;
            (guard.map.len(), guard.used_bytes)
        };
        let (hot_entries, hot_bytes) = {
            let hguard = self.hot_ranges.lock().unwrap_or_else(|e| e.into_inner());
            let mut cnt = 0usize;
            let mut bytes = 0usize;
            for hr in hguard.iter() {
                let len = hr
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data
                    .len();
                if len > 0 {
                    cnt += 1;
                    bytes += len;
                }
            }
            (cnt, bytes)
        };
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits + misses;
        ChunkCacheStats {
            entries: chunk_entries + hot_entries,
            used_bytes: chunk_bytes + hot_bytes,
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

/// Detached background downloader that fills a `HotRange` `[hr.start ..= hr.target_end]`
/// from Quark even if the triggering client disconnects after reading only a few KB.
async fn fill_hot_range_detached(state: Arc<AppState>, hr: Arc<HotRange>, timeout: Duration) {
    let idle_timeout = timeout.max(Duration::from_secs(15));
    let mut cur_start = hr.start;
    let end = hr.target_end;
    let mut consecutive_failures = 0u8;
    let mut total_attempts = 0u8;
    let mut last_err = String::from("unknown error");

    while cur_start <= end && consecutive_failures < 3 && total_attempts < 6 {
        total_attempts += 1;
        let range_val = format!("bytes={cur_start}-{end}");
        let link = match state.quark.get_download_link(&hr.fid).await {
            Ok(l) => l,
            Err(e) => {
                last_err = e.to_string();
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(200 * consecutive_failures as u64)).await;
                continue;
            }
        };
        let qcfg = state.quark.config_snapshot().await;
        let mut headers = match QuarkDriver::build_download_headers(&qcfg, &link.extra_cookies) {
            Ok(h) => h,
            Err(e) => {
                hr.finish_err(e.to_string());
                return;
            }
        };
        let Ok(rv) = HeaderValue::from_str(&range_val) else {
            hr.finish_err("invalid range header".into());
            return;
        };
        headers.insert(header::RANGE, rv);

        let sem = state.proxy_semaphore.read().await.clone();
        let Ok(_permit) = sem.acquire_owned().await else {
            hr.finish_err("proxy semaphore closed".into());
            return;
        };

        let resp_res = tokio::time::timeout(
            timeout,
            state.http.get(&link.url).headers(headers).send(),
        )
        .await;
        let resp = match resp_res {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                last_err = e.to_string();
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(250 * consecutive_failures as u64)).await;
                continue;
            }
            Err(_) => {
                last_err = format!("hot range connect timeout ({range_val})");
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(250 * consecutive_failures as u64)).await;
                continue;
            }
        };
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            state.quark.invalidate_link_if_matches(&hr.fid, &link.url).await;
            last_err = format!("upstream {code}");
            consecutive_failures += 1;
            continue;
        }
        if code != 206 {
            last_err = format!("upstream HTTP {code} for {range_val}");
            if code >= 500 || code == 429 {
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_millis(300 * consecutive_failures as u64)).await;
                continue;
            }
            hr.finish_err(last_err);
            return;
        }

        let mut body_stream = resp.bytes_stream();
        let before = cur_start;
        let mut stream_err: Option<String> = None;
        while cur_start <= end {
            match tokio::time::timeout(idle_timeout, body_stream.next()).await {
                Ok(Some(Ok(mut piece))) => {
                    if piece.is_empty() {
                        continue;
                    }
                    let remain = (end - cur_start + 1) as usize;
                    if piece.len() > remain {
                        piece = piece.slice(..remain);
                    }
                    let n = piece.len() as u64;
                    state.quark_rx_bytes.fetch_add(n, Ordering::Relaxed);
                    hr.append(&piece);
                    cur_start += n;
                }
                Ok(Some(Err(e))) => {
                    stream_err = Some(e.to_string());
                    break;
                }
                Ok(None) => {
                    if cur_start <= end {
                        stream_err = Some(format!("unexpected EOF in hot range ({range_val})"));
                    }
                    break;
                }
                Err(_) => {
                    stream_err = Some(format!("hot range idle timeout ({range_val})"));
                    break;
                }
            }
        }
        if let Some(e) = stream_err {
            last_err = e;
            if cur_start.saturating_sub(before) >= 64 * 1024 {
                consecutive_failures = 0;
            } else {
                consecutive_failures += 1;
            }
            tokio::time::sleep(Duration::from_millis(250 * consecutive_failures.max(1) as u64)).await;
            continue;
        }
        hr.finish_ok();
        return;
    }
    hr.finish_err(last_err);
}

/// Stream from `[cur_pos ..= stop_end]` using detached 2 MB `HotRange` read-ahead buffers.
/// Returns `Ok(true)` if all bytes up to `stop_end` were delivered, `Ok(false)` if client closed.
#[allow(clippy::too_many_arguments)]
async fn stream_via_hot_ranges(
    state: Arc<AppState>,
    fid: &str,
    mut cur_pos: u64,
    stop_end: u64,
    file_size: u64,
    timeout: Duration,
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    is_internal: bool,
    total_sent: &mut u64,
    rate_limit_bps: u64,
    pace_start: std::time::Instant,
) -> anyhow::Result<bool> {
    const BURST_BYTES: u64 = 4 * 1024 * 1024;
    while cur_pos <= stop_end {
        if tx.is_closed() {
            return Ok(false);
        }
        let hr_end = (cur_pos + HOT_RANGE_LEN - 1)
            .min(file_size - 1);
        let (hr, is_new) = state.chunk_cache.get_or_register_hot(fid, cur_pos, hr_end);
        if is_new {
            let bg_state = state.clone();
            let bg_hr = hr.clone();
            tokio::spawn(async move {
                fill_hot_range_detached(bg_state, bg_hr, timeout).await;
            });
        } else if hr.target_end.saturating_sub(cur_pos) < HOT_PREFETCH_THRESHOLD
            && hr.target_end + 1 < file_size
        {
            // Sustained read nearing the end of an active HotRange: proactively prefetch the next
            // contiguous 4 MB window in the background so ping-pong playback never stalls on boundary.
            let next_start = hr.target_end + 1;
            let next_end = (next_start + HOT_RANGE_LEN - 1).min(file_size - 1);
            let (next_hr, next_is_new) =
                state.chunk_cache.get_or_register_hot(fid, next_start, next_end);
            if next_is_new {
                let bg_state = state.clone();
                tokio::spawn(async move {
                    fill_hot_range_detached(bg_state, next_hr, timeout).await;
                });
            }
        }

        let seg_end = hr.target_end.min(stop_end);
        while cur_pos <= seg_end {
            let max_take = ((seg_end - cur_pos + 1) as usize).min(32 * 1024);
            let read_res = tokio::select! {
                biased;
                _ = tx.closed() => return Ok(false),
                r = hr.read_at(cur_pos, max_take) => r,
            };
            match read_res {
                Ok(Some(piece)) => {
                    let n = piece.len() as u64;
                    if tx.send(Ok(piece)).await.is_err() {
                        return Ok(false);
                    }
                    cur_pos += n;
                    *total_sent += n;
                    if !is_internal && rate_limit_bps > 0 && *total_sent > BURST_BYTES {
                        let expected = Duration::from_secs_f64(
                            (*total_sent - BURST_BYTES) as f64 / rate_limit_bps as f64,
                        );
                        let elapsed = pace_start.elapsed();
                        if expected > elapsed {
                            tokio::time::sleep(expected - elapsed).await;
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => bail!("{e}"),
            }
        }
    }
    Ok(true)
}

/// Compute slow-start prefetch window based on bytes already delivered to the client.
/// Prevents quick seeks/probes from firing a full-concurrency storm that starves the head byte.
fn slow_start_window(total_sent: u64, max_window: usize) -> usize {
    let cap = max_window.max(1);
    if total_sent == 0 {
        1
    } else if total_sent < 2 * 1024 * 1024 {
        cap.min(2)
    } else if total_sent < 8 * 1024 * 1024 {
        cap.min(4)
    } else {
        cap
    }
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

    // Tight channel bound (4 * 32 KB = 128 KB) provides real backpressure so short ping-pong reads
    // (1-25 KB) never over-buffer megabytes or spill prematurely into background ChunkCache prefetches.
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let session_key = format!("play:{item_id}:{client_ip}");
    let req_started = std::time::Instant::now();

    let is_internal = user_id == "internal-ffmpeg";
    let rate_limit_bps: u64 = if is_internal {
        0
    } else {
        state.settings_snapshot().await.proxy_rate_limit_mbps * 1024 * 1024
    };
    let prod_state = state.clone();
    let prod_fid = fid.to_string();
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

        // Fast-path for cold head chunk (especially non-aligned seeks or non-interleaved ping-pong MP4s):
        // if `first_chunk` is not yet in ChunkCache, serve `[start .. first_chunk_end]` through detached
        // 2 MB HotRange read-ahead buffers. Even if the player disconnects after reading 1-25 KB to jump
        // to the other track (e.g. audio at EOF), the detached 2 MB buffer finishes filling in RAM so the
        // next hundreds of ping-pong seeks hit memory in <0.1 ms!
        let head_key = ChunkKey {
            fid: prod_fid.clone(),
            chunk_size,
            index: first_chunk,
        };
        if prod_state.chunk_cache.try_get(&head_key).await.is_none() {
            // Ensure head_end is at least 1 MB ahead of start (aligned to a chunk boundary) so a
            // short 25 KB ping-pong read near a chunk boundary never spills into ChunkCache.
            let mut target_boundary_chunk = first_chunk + 1;
            let mut head_end = (target_boundary_chunk * chunk_size - 1)
                .min(end)
                .min(file_size - 1);
            if head_end.saturating_sub(start) < 1024 * 1024 && head_end < end.min(file_size - 1) {
                target_boundary_chunk += 1;
                head_end = (target_boundary_chunk * chunk_size - 1)
                    .min(end)
                    .min(file_size - 1);
            }
            match stream_via_hot_ranges(
                prod_state.clone(),
                &prod_fid,
                start,
                head_end,
                file_size,
                timeout,
                &tx,
                is_internal,
                &mut total_sent,
                rate_limit_bps,
                pace_start,
            )
            .await
            {
                Ok(true) => {
                    next_spawn = target_boundary_chunk;
                }
                Ok(false) => {
                    return;
                }
                Err(e) => {
                    tracing::error!(fid = %prod_fid, "hot-range head fetch failed: {e:#}");
                    prod_state
                        .push_log("error", "stream", format!("首段预读失败 ({prod_item_name}): {e}"))
                        .await;
                    let _ = tx.send(Err(std::io::Error::other(e))).await;
                    return;
                }
            }
        }

        // Sliding-window loop with slow-start ramp:
        // - Before the client receives initial bytes (total_sent == 0), keep concurrency at 1 so the
        //   front chunk gets 100% of upstream bandwidth and streams immediately via StreamTap.
        // - Once bytes flow to the client, ramp prefetch concurrency smoothly (2 -> 4 -> window).
        loop {
            if tx.is_closed() {
                break;
            }
            let cur_win = slow_start_window(total_sent, window);
            while next_spawn <= last_chunk && inflight.len() < cur_win {
                let is_front = inflight.is_empty();
                let (guard, tap_rx) = spawn_one(next_spawn, is_front);
                inflight.push_back((next_spawn, guard, tap_rx));
                next_spawn += 1;
            }

            let Some((idx, mut handle_guard, tap_rx)) = inflight.pop_front() else {
                break;
            };

            // If we already have steady consumption, top up the prefetch window immediately
            let post_win = slow_start_window(total_sent, window);
            while next_spawn <= last_chunk && inflight.len() + 1 < post_win {
                let (guard, rx_opt) = spawn_one(next_spawn, false);
                inflight.push_back((next_spawn, guard, rx_opt));
                next_spawn += 1;
            }

            // If this is the front chunk and it was a cache miss (not coalesced), forward incoming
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
                        pace(total_sent).await;
                    }
                    // Once client has received >= 512 KB of the front chunk, allow next chunk to
                    // start prefetching in parallel so chunk 0 -> chunk 1 transition is seamless.
                    if total_sent >= 512 * 1024 && next_spawn <= last_chunk {
                        let ramp_win = slow_start_window(total_sent, window);
                        while next_spawn <= last_chunk && inflight.len() + 1 < ramp_win {
                            let (guard, rx_opt) = spawn_one(next_spawn, false);
                            inflight.push_back((next_spawn, guard, rx_opt));
                            next_spawn += 1;
                        }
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

            // Yield in 64 KB sub-slices so Hyper flushes smoothly with tight backpressure
            let sub_size = 64 * 1024;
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
    if !is_internal {
        let now = now_unix();
        let mut guard = state.active_streams.write().await;
        if let Some((existing, handle_slot)) = guard.get_mut(&session_key) {
            let cur_pos = existing.range_start.saturating_add(existing.bytes_sent);
            let is_near_eof_audio = file_size > 0
                && start >= file_size.saturating_mul(95) / 100
                && existing.range_start < file_size.saturating_mul(90) / 100
                && now.saturating_sub(existing.started_at) <= 5;
            let is_sequential = start >= existing.range_start
                && start <= cur_pos.saturating_add(16 * 1024 * 1024);
            if !is_near_eof_audio && !is_sequential {
                // Genuine user seek to a new position: reset session origin
                existing.range_start = start;
                existing.range_end = end;
                existing.bytes_sent = 0;
            }
            existing.range = range_hdr.map(|s| s.to_string());
            existing.started_at = now;
            if !client_ua.is_empty() {
                existing.user_agent = client_ua;
            }
            *handle_slot = Some(abort_handle.clone());
        } else {
            let info = ActiveStreamInfo {
                id: session_key.clone(),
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
                started_at: now,
            };
            guard.insert(session_key.clone(), (info, Some(abort_handle.clone())));
        }
    }

    let stream = ChannelStream {
        rx,
        state,
        session_key,
        abort_handle,
        track_tx: !is_internal,
        req_started,
        stream_bytes_sent: 0,
        last_reported_bytes: 0,
    };

    (status, out_headers, Body::from_stream(stream)).into_response()
}

struct ChannelStream {
    rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
    state: Arc<AppState>,
    session_key: String,
    abort_handle: tokio::task::AbortHandle,
    track_tx: bool,
    req_started: std::time::Instant,
    stream_bytes_sent: u64,
    last_reported_bytes: u64,
}

impl Stream for ChannelStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let poll = self.rx.poll_recv(cx);
        if self.track_tx {
            if let Poll::Ready(Some(Ok(ref bytes))) = poll {
                let n = bytes.len() as u64;
                self.state
                    .proxy_tx_bytes
                    .fetch_add(n, Ordering::Relaxed);
                self.stream_bytes_sent += n;
                let delta = self.stream_bytes_sent - self.last_reported_bytes;
                if delta >= 64 * 1024 {
                    self.last_reported_bytes = self.stream_bytes_sent;
                    if let Ok(mut guard) = self.state.active_streams.try_write() {
                        if let Some((info, _)) = guard.get_mut(&self.session_key) {
                            info.bytes_sent = info.bytes_sent.saturating_add(delta);
                            info.started_at = now_unix();
                        }
                    }
                }
            }
        }
        poll
    }
}

impl Drop for ChannelStream {
    fn drop(&mut self) {
        self.rx.close();
        self.abort_handle.abort();
        if !self.track_tx {
            return;
        }
        let state = self.state.clone();
        let key = self.session_key.clone();
        let rem_delta = self.stream_bytes_sent.saturating_sub(self.last_reported_bytes);
        let was_long_stream = self.req_started.elapsed() >= Duration::from_secs(2);
        let my_id = self.abort_handle.id();
        tokio::spawn(async move {
            let mut guard = state.active_streams.write().await;
            if let Some((info, handle_slot)) = guard.get_mut(&key) {
                if rem_delta > 0 {
                    info.bytes_sent = info.bytes_sent.saturating_add(rem_delta);
                }
                let is_mine = handle_slot.as_ref().is_some_and(|h| h.id() == my_id);
                if is_mine {
                    if was_long_stream {
                        // Long continuous stream closed cleanly: remove immediately
                        guard.remove(&key);
                    } else {
                        // Short ping-pong read (e.g. non-interleaved MP4): keep session visible
                        // without flickering; background reaper clears it after 12s of inactivity.
                        *handle_slot = None;
                        info.started_at = now_unix();
                    }
                }
            }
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

    #[test]
    fn slow_start_window_ramps_smoothly() {
        assert_eq!(slow_start_window(0, 12), 1);
        assert_eq!(slow_start_window(512 * 1024, 12), 2);
        assert_eq!(slow_start_window(3 * 1024 * 1024, 12), 4);
        assert_eq!(slow_start_window(10 * 1024 * 1024, 12), 12);
        assert_eq!(slow_start_window(10 * 1024 * 1024, 3), 3);
    }

    #[tokio::test]
    async fn hot_range_cache_coalesces_ping_pong_reads() {
        let cache = ChunkCache::new(32 * 1024 * 1024);
        // Simulate non-interleaved MP4: video at 9.7MB, audio at 2.742GB
        let (v_hr, v_new) = cache.get_or_register_hot("fid1", 9_700_000, 11_700_000);
        assert!(v_new);
        v_hr.append(&vec![0xAA; 65536]);

        let (a_hr, a_new) = cache.get_or_register_hot("fid1", 2_742_147_846, 2_744_147_846);
        assert!(a_new);
        a_hr.append(&vec![0xBB; 65536]);

        // Subsequent ping-pong reads inside both windows MUST hit existing HotRanges (is_new == false)
        let (v_hit, v_is_new) = cache.get_or_register_hot("fid1", 9_717_651, 11_717_651);
        assert!(!v_is_new);
        let v_bytes = v_hit.read_at(9_717_651, 1024).await.unwrap().unwrap();
        assert_eq!(v_bytes.len(), 1024);
        assert_eq!(v_bytes[0], 0xAA);

        let (a_hit, a_is_new) = cache.get_or_register_hot("fid1", 2_742_148_856, 2_744_148_856);
        assert!(!a_is_new);
        let a_bytes = a_hit.read_at(2_742_148_856, 1010).await.unwrap().unwrap();
        assert_eq!(a_bytes.len(), 1010);
        assert_eq!(a_bytes[0], 0xBB);

        // stats() and cached_ranges_for_fid() must reflect HotRange entries and bytes
        let st = cache.stats().await;
        assert_eq!(st.entries, 2);
        assert_eq!(st.used_bytes, 131072);
        let (total_c, ranges) = cache.cached_ranges_for_fid("fid1").await;
        assert_eq!(total_c, 131072);
        assert_eq!(ranges.len(), 2);
    }
}
