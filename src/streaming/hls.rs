use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::process::Child;
use tokio::sync::Mutex;

use crate::state::{ActiveStreamInfo, AppState};
use crate::util::now_unix;

pub const HLS_SEG_SECS: f64 = 6.0;
const IDLE_TIMEOUT_SECS: u64 = 45;
const SEG_WAIT_TIMEOUT_SECS: u64 = 30;
const FORWARD_LOOKAHEAD_SEGS: u32 = 5;

#[derive(Debug, Clone)]
pub struct HlsTranscodeParams {
    pub session_key: String,
    pub item_id: String,
    pub fid: String,
    pub item_name: String,
    pub user_id: String,
    pub client_ip: String,
    pub user_agent: String,
    pub duration_secs: f64,
    pub video_bitrate: u64,
    pub max_height: u32,
    pub audio_stream_index: Option<i64>,
}

struct HlsSession {
    dir: PathBuf,
    user_id: String,
    item_id: String,
    video_bitrate: u64,
    max_height: u32,
    audio_stream_index: Option<i64>,
    start_seg: u32,
    child: Option<Child>,
    last_access: Instant,
    bytes_sent: u64,
}

impl HlsSession {
    async fn kill_child(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), c.wait()).await;
        }
    }

    fn clean_segments(&self) {
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for entry in rd.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    fn highest_ready_segment(&self) -> Option<u32> {
        let rd = std::fs::read_dir(&self.dir).ok()?;
        let mut best: Option<u32> = None;
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if let Some(num_str) = s.strip_prefix("seg_").and_then(|x| x.strip_suffix(".ts")) {
                if let Ok(n) = num_str.parse::<u32>() {
                    best = Some(best.map_or(n, |b| b.max(n)));
                }
            }
        }
        best
    }
}

impl Drop for HlsSession {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.start_kill();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub struct HlsSessionManager {
    base_dir: PathBuf,
    max_concurrent: AtomicUsize,
    sessions: Mutex<HashMap<String, Arc<Mutex<HlsSession>>>>,
}

impl HlsSessionManager {
    pub fn new(max_concurrent: usize) -> Self {
        let base_dir = std::env::temp_dir().join("qtj_hls");
        // Clean stale segments left over from previous runs
        let _ = std::fs::remove_dir_all(&base_dir);
        let _ = std::fs::create_dir_all(&base_dir);
        Self {
            base_dir,
            max_concurrent: AtomicUsize::new(max_concurrent.clamp(1, 4)),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_max_concurrent(&self, n: usize) {
        self.max_concurrent.store(n.clamp(1, 4), Ordering::Relaxed);
    }

    pub async fn stop_session(&self, state: &AppState, raw_key: &str) {
        let key = sanitize_session_key(raw_key);
        let removed = self.sessions.lock().await.remove(&key);
        if let Some(sess_arc) = removed {
            let mut s = sess_arc.lock().await;
            s.kill_child().await;
            let _ = std::fs::remove_dir_all(&s.dir);
            let active_key = format!("local_hls:{key}");
            state.active_streams.write().await.remove(&active_key);
            tracing::info!(session_key = %key, "Stopped local FFmpeg HLS session");
        }
    }

    pub async fn reap_idle(&self, state: &AppState) {
        let keys_to_check: Vec<(String, Arc<Mutex<HlsSession>>)> = {
            let guard = self.sessions.lock().await;
            guard.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut expired = Vec::new();
        for (k, sess_arc) in keys_to_check {
            if let Ok(s) = sess_arc.try_lock() {
                if s.last_access.elapsed().as_secs() >= IDLE_TIMEOUT_SECS {
                    expired.push(k);
                }
            }
        }
        for k in expired {
            self.stop_session(state, &k).await;
        }
    }

    /// Serve a single VOD HLS `.ts` segment, spawning or seeking the FFmpeg worker on demand.
    pub async fn serve_segment(
        &self,
        state: Arc<AppState>,
        params: HlsTranscodeParams,
        seg_index: u32,
        method: Method,
    ) -> Response {
        if state.ffmpeg_version.is_none() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "ffmpeg is not installed on server",
            )
                .into_response();
        }

        let seg_count = segment_count(params.duration_secs);
        if seg_index >= seg_count {
            return StatusCode::NOT_FOUND.into_response();
        }

        if method == Method::HEAD {
            let mut h = HeaderMap::new();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp2t"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            return (StatusCode::OK, h, Body::empty()).into_response();
        }

        let key = sanitize_session_key(&params.session_key);
        let sess_arc = match self.get_or_create_session(&state, &key, &params).await {
            Ok(s) => s,
            Err(resp) => return resp,
        };

        let seg_file_name = format!("seg_{seg_index:06}.ts");
        let seg_path = {
            let mut sess = sess_arc.lock().await;
            sess.last_access = Instant::now();
            let path = sess.dir.join(&seg_file_name);

            // Fast path: already transcoded and finalized on disk
            if path.exists() {
                path
            } else {
                // Check if params changed (e.g. client rewrote AudioStreamIndex on same PlaySessionId)
                let params_changed = sess.item_id != params.item_id
                    || sess.video_bitrate != params.video_bitrate
                    || sess.max_height != params.max_height
                    || sess.audio_stream_index != params.audio_stream_index;

                let child_alive = match sess.child.as_mut() {
                    Some(c) => matches!(c.try_wait(), Ok(None)),
                    None => false,
                };
                let highest = sess.highest_ready_segment();
                let upper_window = highest
                    .unwrap_or(sess.start_seg)
                    .saturating_add(FORWARD_LOOKAHEAD_SEGS);
                let in_window = child_alive && seg_index >= sess.start_seg && seg_index <= upper_window;

                if params_changed || !in_window {
                    sess.kill_child().await;
                    sess.clean_segments();
                    sess.item_id = params.item_id.clone();
                    sess.video_bitrate = params.video_bitrate;
                    sess.max_height = params.max_height;
                    sess.audio_stream_index = params.audio_stream_index;
                    sess.start_seg = seg_index;

                    let settings = state.settings_snapshot().await;
                    match spawn_hls_ffmpeg(
                        &state,
                        &sess.dir,
                        &params,
                        seg_index,
                        settings.ffmpeg_max_threads,
                    ) {
                        Ok(child) => {
                            sess.child = Some(child);
                            tracing::info!(
                                session_key = %key,
                                item_id = %params.item_id,
                                start_seg = seg_index,
                                video_bitrate = params.video_bitrate,
                                max_height = params.max_height,
                                threads = settings.ffmpeg_max_threads,
                                "Spawned local FFmpeg HLS transcode worker"
                            );
                        }
                        Err(e) => {
                            tracing::error!(item_id = %params.item_id, "Failed to spawn FFmpeg HLS worker: {e}");
                            state
                                .push_log("error", "transcode", format!("本机 HLS 转码启动失败 ({}): {e}", params.item_name))
                                .await;
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                format!("ffmpeg spawn failed: {e}"),
                            )
                                .into_response();
                        }
                    }
                }
                path
            }
        };

        // Wait outside the session lock until FFmpeg atomically renames seg_XXXXXX.ts into place
        let deadline = Instant::now() + Duration::from_secs(SEG_WAIT_TIMEOUT_SECS);
        let mut ticks = 0u32;
        while !seg_path.exists() {
            if Instant::now() >= deadline {
                tracing::warn!(session_key = %key, seg_index, "Timed out waiting for HLS segment");
                return (StatusCode::GATEWAY_TIMEOUT, "HLS segment timeout").into_response();
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
            ticks += 1;
            if ticks % 5 == 0 {
                if let Ok(mut sess) = sess_arc.try_lock() {
                    sess.last_access = Instant::now();
                    if let Some(c) = sess.child.as_mut() {
                        if let Ok(Some(status)) = c.try_wait() {
                            if !seg_path.exists() {
                                tracing::warn!(
                                    session_key = %key,
                                    seg_index,
                                    exit_status = %status,
                                    "FFmpeg exited before producing requested segment"
                                );
                                return (
                                    StatusCode::BAD_GATEWAY,
                                    "ffmpeg exited before segment ready",
                                )
                                    .into_response();
                            }
                        }
                    }
                }
            }
        }

        let bytes = match tokio::fs::read(&seg_path).await {
            Ok(b) if !b.is_empty() => b,
            _ => return StatusCode::NOT_FOUND.into_response(),
        };

        let n = bytes.len() as u64;
        state.proxy_tx_bytes.fetch_add(n, Ordering::Relaxed);
        let total_sent = {
            let mut sess = sess_arc.lock().await;
            sess.last_access = Instant::now();
            sess.bytes_sent = sess.bytes_sent.saturating_add(n);
            sess.bytes_sent
        };

        // Track in active_streams for Admin Dashboard visibility & kill support
        let active_key = format!("local_hls:{key}");
        let label = format!(
            "{} [本机转码 · {}p {}Mbps]",
            params.item_name,
            params.max_height,
            format_mbps(params.video_bitrate)
        );
        let now = now_unix();
        {
            let mut guard = state.active_streams.write().await;
            if let Some((info, _)) = guard.get_mut(&active_key) {
                info.bytes_sent = total_sent;
                info.started_at = now;
                info.range = Some(format!("HLS seg {seg_index}/{seg_count}"));
            } else {
                let info = ActiveStreamInfo {
                    id: active_key.clone(),
                    fid: params.fid.clone(),
                    item_id: params.item_id.clone(),
                    item_name: label,
                    user_id: params.user_id.clone(),
                    client_ip: params.client_ip.clone(),
                    range: Some(format!("HLS seg {seg_index}/{seg_count}")),
                    file_size: 0,
                    range_start: 0,
                    range_end: 0,
                    user_agent: params.user_agent.clone(),
                    bytes_sent: total_sent,
                    cached_bytes: 0,
                    cached_ranges: Vec::new(),
                    started_at: now,
                };
                guard.insert(active_key, (info, None));
            }
        }

        let mut out_headers = HeaderMap::new();
        out_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp2t"));
        out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        out_headers.insert(
            header::HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        );
        if let Ok(v) = HeaderValue::from_str(&n.to_string()) {
            out_headers.insert(header::CONTENT_LENGTH, v);
        }
        (StatusCode::OK, out_headers, Body::from(bytes)).into_response()
    }

    async fn get_or_create_session(
        &self,
        state: &AppState,
        key: &str,
        params: &HlsTranscodeParams,
    ) -> Result<Arc<Mutex<HlsSession>>, Response> {
        {
            let guard = self.sessions.lock().await;
            if let Some(existing) = guard.get(key) {
                return Ok(existing.clone());
            }
        }

        // Reap idle sessions before enforcing concurrency cap
        self.reap_idle(state).await;

        let max_conc = self.max_concurrent.load(Ordering::Relaxed).max(1);
        let evict_key: Option<String> = {
            let guard = self.sessions.lock().await;
            if let Some(existing) = guard.get(key) {
                return Ok(existing.clone());
            }
            if guard.len() >= max_conc {
                // Evict oldest session belonging to the same user (e.g. switched bitrate/episode)
                let mut oldest_same_user: Option<(String, Instant)> = None;
                for (k, s_arc) in guard.iter() {
                    if let Ok(s) = s_arc.try_lock() {
                        if s.user_id == params.user_id {
                            if oldest_same_user.as_ref().is_none_or(|(_, t)| s.last_access < *t) {
                                oldest_same_user = Some((k.clone(), s.last_access));
                            }
                        }
                    }
                }
                if let Some((ek, _)) = oldest_same_user {
                    Some(ek)
                } else {
                    tracing::warn!(
                        active = guard.len(),
                        max_conc,
                        "Rejected local FFmpeg HLS session: concurrency limit reached"
                    );
                    return Err((
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Local FFmpeg transcode concurrency limit reached",
                    )
                        .into_response());
                }
            } else {
                None
            }
        };

        if let Some(ek) = evict_key {
            self.stop_session(state, &ek).await;
        }

        let dir = self.base_dir.join(key);
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create hls temp dir: {e}"),
            )
                .into_response());
        }

        let session = Arc::new(Mutex::new(HlsSession {
            dir,
            user_id: params.user_id.clone(),
            item_id: params.item_id.clone(),
            video_bitrate: params.video_bitrate,
            max_height: params.max_height,
            audio_stream_index: params.audio_stream_index,
            start_seg: 0,
            child: None,
            last_access: Instant::now(),
            bytes_sent: 0,
        }));

        let mut guard = self.sessions.lock().await;
        Ok(guard
            .entry(key.to_string())
            .or_insert_with(|| session)
            .clone())
    }
}

fn spawn_hls_ffmpeg(
    state: &Arc<AppState>,
    dir: &Path,
    params: &HlsTranscodeParams,
    start_seg: u32,
    max_threads: usize,
) -> std::io::Result<Child> {
    let seek_secs = (start_seg as f64) * HLS_SEG_SECS;
    let input_url = format!(
        "http://127.0.0.1:{}/Videos/{}/stream?internal=1",
        state.listen_port, params.item_id
    );
    let seg_pattern = dir.join("seg_%06d.ts");
    let playlist_path = dir.join("internal.m3u8");

    let video_bps = params.video_bitrate.clamp(250_000, 25_000_000);
    let maxrate = (video_bps as f64 * 1.15) as u64;
    let bufsize = video_bps * 2;
    let max_h = params.max_height.clamp(360, 2160);
    let threads = max_threads.clamp(1, 16);

    let vf = format!("scale=-2:'min({max_h},ih)':flags=fast_bilinear,format=yuv420p");
    let audio_map = match params.audio_stream_index {
        Some(idx) if idx >= 0 => format!("0:{idx}?"),
        _ => "0:a:0?".to_string(),
    };

    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(["-threads", &threads.to_string()]);

    if seek_secs > 0.0 {
        cmd.args(["-ss", &format!("{seek_secs:.3}")]);
    }

    cmd.args(["-i", &input_url])
        .args(["-map", "0:v:0", "-map", &audio_map])
        .args(["-vf", &vf])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "superfast",
            "-profile:v",
            "high",
            "-level",
            "4.1",
            "-b:v",
            &video_bps.to_string(),
            "-maxrate",
            &maxrate.to_string(),
            "-bufsize",
            &bufsize.to_string(),
            "-force_key_frames",
            "expr:gte(t,n_forced*6)",
            "-sc_threshold",
            "0",
        ])
        .args(["-c:a", "aac", "-ac", "2", "-b:a", "192k", "-ar", "48000"])
        .args([
            "-f",
            "hls",
            "-hls_time",
            "6",
            "-hls_list_size",
            "0",
            "-hls_segment_type",
            "mpegts",
            "-start_number",
            &start_seg.to_string(),
            "-hls_flags",
            "independent_segments+temp_file",
            "-hls_segment_filename",
            &seg_pattern.to_string_lossy(),
        ]);

    if seek_secs > 0.0 {
        cmd.args(["-output_ts_offset", &format!("{seek_secs:.3}")]);
    }

    cmd.arg(playlist_path.to_string_lossy().as_ref());

    let mut child = cmd.spawn()?;
    if let Some(mut stderr) = child.stderr.take() {
        let st = state.clone();
        let name = params.item_name.clone();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf).await;
            let msg = String::from_utf8_lossy(&buf).trim().to_string();
            if !msg.is_empty() {
                tracing::warn!(item = %name, "local hls ffmpeg stderr: {msg}");
                st.push_log("warn", "transcode", format!("ffmpeg HLS ({name}): {msg}"))
                    .await;
            }
        });
    }
    Ok(child)
}

pub fn segment_count(duration_secs: f64) -> u32 {
    let dur = if duration_secs > 1.0 { duration_secs } else { 3600.0 };
    (dur / HLS_SEG_SECS).ceil().max(1.0) as u32
}

pub fn render_master_playlist(
    video_bitrate: u64,
    max_height: u32,
    raw_query: &str,
) -> String {
    let bandwidth = video_bitrate.saturating_add(192_000);
    let height = max_height.clamp(360, 2160);
    let width = ((height * 16) / 9) & !1;
    let suffix = if raw_query.is_empty() {
        String::new()
    } else {
        format!("?{raw_query}")
    };
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH={bandwidth},RESOLUTION={width}x{height},CODECS=\"avc1.640029,mp4a.40.2\"\nmain.m3u8{suffix}\n"
    )
}

pub fn render_media_playlist(duration_secs: f64, raw_query: &str) -> String {
    let dur = if duration_secs > 1.0 { duration_secs } else { 3600.0 };
    let count = segment_count(dur);
    let suffix = if raw_query.is_empty() {
        String::new()
    } else {
        format!("?{raw_query}")
    };
    let mut out = String::with_capacity((count as usize) * 48 + 160);
    out.push_str("#EXTM3U\n");
    out.push_str("#EXT-X-VERSION:3\n");
    out.push_str("#EXT-X-TARGETDURATION:6\n");
    out.push_str("#EXT-X-MEDIA-SEQUENCE:0\n");
    out.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");
    for i in 0..count {
        let seg_dur = if i + 1 == count {
            let rem = dur - (i as f64) * HLS_SEG_SECS;
            rem.clamp(0.5, HLS_SEG_SECS)
        } else {
            HLS_SEG_SECS
        };
        out.push_str(&format!("#EXTINF:{seg_dur:.3},\nhls_seg/{i}.ts{suffix}\n"));
    }
    out.push_str("#EXT-X-ENDLIST\n");
    out
}

pub fn sanitize_session_key(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

pub fn target_height_for_bitrate(target_bps: u64, cap_height: u32) -> u32 {
    let ideal = if target_bps <= 800_000 {
        360
    } else if target_bps <= 1_800_000 {
        480
    } else if target_bps <= 4_500_000 {
        720
    } else if target_bps <= 15_000_000 {
        1080
    } else {
        2160
    };
    ideal.min(cap_height.clamp(360, 2160))
}

fn format_mbps(bps: u64) -> String {
    format!("{:.1}", (bps as f64) / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vod_playlist_computes_segments_and_remainder() {
        let m3u8 = render_media_playlist(15.5, "PlaySessionId=abc");
        assert!(m3u8.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
        assert!(m3u8.contains("#EXTINF:6.000,\nhls_seg/0.ts?PlaySessionId=abc\n"));
        assert!(m3u8.contains("#EXTINF:6.000,\nhls_seg/1.ts?PlaySessionId=abc\n"));
        assert!(m3u8.contains("#EXTINF:3.500,\nhls_seg/2.ts?PlaySessionId=abc\n"));
        assert!(m3u8.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn height_selection_respects_cap() {
        assert_eq!(target_height_for_bitrate(600_000, 1080), 360);
        assert_eq!(target_height_for_bitrate(1_500_000, 1080), 480);
        assert_eq!(target_height_for_bitrate(4_000_000, 1080), 720);
        assert_eq!(target_height_for_bitrate(8_000_000, 1080), 1080);
        assert_eq!(target_height_for_bitrate(20_000_000, 1080), 1080);
        assert_eq!(target_height_for_bitrate(20_000_000, 720), 720);
    }
}
