use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;

use crate::state::AppState;
use crate::util::now_unix;

const NEGATIVE_CACHE_SECS: u64 = 600;

fn probe_failed_cache() -> &'static Mutex<HashMap<String, Instant>> {
    static MAP: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn probe_inflight_set() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Spawn a deduplicated background `ffprobe` for `item_id` so `PlaybackInfo` never blocks playback start.
pub fn spawn_background_probe(state: Arc<AppState>, item_id: String) {
    if state.ffmpeg_version.is_none() {
        return;
    }
    // Skip if recently failed (negative cache)
    {
        let mut failed = probe_failed_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(until) = failed.get(&item_id) {
            if Instant::now() < *until {
                return;
            }
            failed.remove(&item_id);
        }
    }
    // Deduplicate concurrent background probes for the same item
    {
        let mut inflight = probe_inflight_set().lock().unwrap_or_else(|e| e.into_inner());
        if !inflight.insert(item_id.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let res = probe_and_cache(&state, &item_id, false).await;
        if let Err(e) = res {
            tracing::warn!(item_id = %item_id, "background ffprobe failed (cached 10m): {e}");
            let mut failed = probe_failed_cache().lock().unwrap_or_else(|e| e.into_inner());
            failed.insert(
                item_id.clone(),
                Instant::now() + Duration::from_secs(NEGATIVE_CACHE_SECS),
            );
        }
        let mut inflight = probe_inflight_set().lock().unwrap_or_else(|e| e.into_inner());
        inflight.remove(&item_id);
    });
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbedStream {
    pub index: i64,
    pub codec_type: String,
    pub codec_name: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub channels: Option<i64>,
    pub sample_rate: Option<String>,
    pub bit_rate: Option<i64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub profile: Option<String>,
    pub pix_fmt: Option<String>,
    pub is_default: bool,
}

/// Select the preferred audio stream index, prioritizing AAC stereo (<=2ch),
/// then any AAC track, then the container's default audio track, then the first audio track.
pub fn preferred_audio_stream_index(streams: &[ProbedStream]) -> Option<i64> {
    let audio: Vec<&ProbedStream> = streams
        .iter()
        .filter(|s| s.codec_type == "audio")
        .collect();
    if audio.is_empty() {
        return None;
    }
    if let Some(s) = audio
        .iter()
        .find(|s| s.codec_name.eq_ignore_ascii_case("aac") && s.channels.unwrap_or(0) <= 2)
    {
        return Some(s.index);
    }
    if let Some(s) = audio
        .iter()
        .find(|s| s.codec_name.eq_ignore_ascii_case("aac"))
    {
        return Some(s.index);
    }
    if let Some(s) = audio.iter().find(|s| s.is_default) {
        return Some(s.index);
    }
    Some(audio[0].index)
}

/// Return the stream index of an existing AAC audio track (preferring <=2ch stereo),
/// or `None` if the media file has no AAC audio track.
pub fn preferred_aac_stream_index(streams: &[ProbedStream]) -> Option<i64> {
    let aac: Vec<&ProbedStream> = streams
        .iter()
        .filter(|s| s.codec_type == "audio" && s.codec_name.eq_ignore_ascii_case("aac"))
        .collect();
    if let Some(s) = aac.iter().find(|s| s.channels.unwrap_or(0) <= 2) {
        return Some(s.index);
    }
    aac.first().map(|s| s.index)
}

pub async fn load_cached_probe(
    pool: &SqlitePool,
    item_id: &str,
) -> Option<(Vec<ProbedStream>, i64)> {
    let row: Option<(String, i64)> =
        sqlx::query_as("SELECT streams_json, probed_at FROM media_probe_cache WHERE item_id = ?")
            .bind(item_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let (json_str, probed_at) = row?;
    let streams: Vec<ProbedStream> = serde_json::from_str(&json_str).ok()?;
    Some((streams, probed_at))
}

pub async fn probe_and_cache(
    state: &Arc<AppState>,
    item_id: &str,
    force: bool,
) -> anyhow::Result<(Vec<ProbedStream>, i64)> {
    if !force {
        if let Some(cached) = load_cached_probe(&state.db, item_id).await {
            return Ok(cached);
        }
    }
    if state.ffmpeg_version.is_none() {
        anyhow::bail!("ffprobe/ffmpeg not installed on server");
    }

    let url = format!(
        "http://127.0.0.1:{}/Videos/{item_id}/stream?internal=1&probe=1",
        state.listen_port
    );
    let mut cmd = tokio::process::Command::new("ffprobe");
    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .args([
            "-v",
            "error",
            "-probesize",
            "5000000",
            "-analyzeduration",
            "5000000",
            "-show_entries",
            "stream=index,codec_type,codec_name,profile,pix_fmt,width,height,channels,sample_rate,bit_rate:stream_disposition=default:stream_tags=language,title",
            "-of",
            "json",
            &url,
        ]);

    let out = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("ffprobe timeout for item_id={item_id}"))?
        .map_err(|e| anyhow::anyhow!("failed to run ffprobe: {e}"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        anyhow::bail!("ffprobe failed: {err}");
    }

    let raw: Value = serde_json::from_slice(&out.stdout)?;
    let mut streams = Vec::new();
    if let Some(arr) = raw.get("streams").and_then(Value::as_array) {
        for s in arr {
            let codec_type = s
                .get("codec_type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if !matches!(codec_type.as_str(), "video" | "audio" | "subtitle") {
                continue;
            }
            let index = s.get("index").and_then(Value::as_i64).unwrap_or(0);
            let codec_name = s
                .get("codec_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let width = s.get("width").and_then(Value::as_i64);
            let height = s.get("height").and_then(Value::as_i64);
            let channels = s.get("channels").and_then(Value::as_i64);
            let sample_rate = s
                .get("sample_rate")
                .and_then(Value::as_str)
                .map(|v| v.to_string());
            let bit_rate = s
                .get("bit_rate")
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<i64>().ok())
                .or_else(|| s.get("bit_rate").and_then(Value::as_i64));
            let tags = s.get("tags");
            let language = tags
                .and_then(|t| t.get("language"))
                .and_then(Value::as_str)
                .map(|v| v.to_string());
            let title = tags
                .and_then(|t| t.get("title"))
                .and_then(Value::as_str)
                .map(|v| v.to_string());
            let profile = s
                .get("profile")
                .and_then(Value::as_str)
                .map(|v| v.to_string());
            let pix_fmt = s
                .get("pix_fmt")
                .and_then(Value::as_str)
                .map(|v| v.to_string());
            let is_default = s
                .get("disposition")
                .and_then(|d| d.get("default"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
                != 0;
            streams.push(ProbedStream {
                index,
                codec_type,
                codec_name,
                width,
                height,
                channels,
                sample_rate,
                bit_rate,
                language,
                title,
                profile,
                pix_fmt,
                is_default,
            });
        }
    }

    let now = now_unix();
    let json_str = serde_json::to_string(&streams)?;
    let _ = sqlx::query(
        "INSERT INTO media_probe_cache (item_id, streams_json, probed_at)
         VALUES (?, ?, ?)
         ON CONFLICT(item_id) DO UPDATE SET
            streams_json = excluded.streams_json,
            probed_at = excluded.probed_at",
    )
    .bind(item_id)
    .bind(&json_str)
    .bind(now)
    .execute(&state.db)
    .await;

    Ok((streams, now))
}
