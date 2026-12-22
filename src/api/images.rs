use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::process::Command;

use crate::state::AppState;

struct CoverSource {
    owner_id: String,
    source: String,
    is_backdrop: bool,
}

fn fnv1a_64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

async fn library_cover_sources(state: &AppState, library_id: &str) -> Option<(String, Vec<CoverSource>)> {
    let rows: Vec<(String, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, poster_source, backdrop_source, tmdb_id
         FROM media_items
         WHERE library_id = ?
           AND item_type IN ('Series', 'Movie')
           AND (backdrop_source IS NOT NULL OR poster_source IS NOT NULL)
         ORDER BY updated_at DESC, id ASC
         LIMIT 24",
    )
    .bind(library_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut picks: Vec<CoverSource> = Vec::new();
    for (id, poster, backdrop, tmdb_id) in rows {
        let dedup_key = tmdb_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| format!("tmdb:{s}"))
            .unwrap_or_else(|| format!("id:{id}"));
        if !seen_keys.insert(dedup_key) {
            continue;
        }
        if let Some(src) = backdrop.filter(|s| !s.trim().is_empty()) {
            picks.push(CoverSource {
                owner_id: id,
                source: src,
                is_backdrop: true,
            });
        } else if let Some(src) = poster.filter(|s| !s.trim().is_empty()) {
            picks.push(CoverSource {
                owner_id: id,
                source: src,
                is_backdrop: false,
            });
        }
        if picks.len() >= 4 {
            break;
        }
    }
    if picks.is_empty() {
        return None;
    }
    let sig: String = picks
        .iter()
        .map(|p| format!("{}:{}:{}", p.owner_id, if p.is_backdrop { "b" } else { "p" }, p.source))
        .collect::<Vec<_>>()
        .join("|");
    let tag = format!("lib-{:016x}", fnv1a_64(&sig));
    Some((tag, picks))
}

pub async fn library_image_tag(state: &AppState, library_id: &str) -> Option<String> {
    library_cover_sources(state, library_id).await.map(|(tag, _)| tag)
}

async fn ensure_cached_media_image(
    state: &AppState,
    owner_id: &str,
    source: &str,
    is_backdrop: bool,
) -> Option<(PathBuf, Vec<u8>)> {
    let cache_name = format!(
        "{}_{}.img",
        owner_id,
        if is_backdrop { "backdrop" } else { "primary" }
    );
    let cache_path = state.images_dir.join(&cache_name);
    if let Ok(data) = tokio::fs::read(&cache_path).await {
        if !data.is_empty() {
            return Some((cache_path, data));
        }
    }

    let fetched = if let Some(fid) = source.strip_prefix("quark:") {
        state
            .quark
            .download_small_bytes(fid, 10 * 1024 * 1024)
            .await
            .map(|(b, _)| b)
    } else if let Some(tmdb_path) = source.strip_prefix("tmdb:") {
        let size = if is_backdrop { "w1280" } else { "w500" };
        let url = format!("https://image.tmdb.org/t/p/{size}{tmdb_path}");
        async {
            let r = state
                .http
                .get(&url)
                .timeout(Duration::from_secs(20))
                .send()
                .await?
                .error_for_status()?;
            Ok::<Vec<u8>, anyhow::Error>(r.bytes().await?.to_vec())
        }
        .await
    } else {
        return None;
    };

    match fetched {
        Ok(data) if !data.is_empty() => {
            let _ = tokio::fs::write(&cache_path, &data).await;
            Some((cache_path, data))
        }
        _ => None,
    }
}

fn image_response(bytes: Vec<u8>, head_only: bool) -> Response {
    let ct = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(b"RIFF") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    if let Ok(v) = HeaderValue::from_str(&bytes.len().to_string()) {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    if head_only {
        (StatusCode::OK, headers, Body::empty()).into_response()
    } else {
        (StatusCode::OK, headers, Body::from(bytes)).into_response()
    }
}

async fn cleanup_old_library_collages(images_dir: &std::path::Path, library_id: &str, keep_name: &str) {
    let prefix = format!("lib_{library_id}_");
    if let Ok(mut rd) = tokio::fs::read_dir(images_dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            if let Some(name) = entry.file_name().to_str() {
                if name.starts_with(&prefix) && name != keep_name && name.ends_with(".jpg") {
                    let _ = tokio::fs::remove_file(entry.path()).await;
                }
            }
        }
    }
}

async fn build_collage_ffmpeg(inputs: &[PathBuf], out_path: &std::path::Path) -> bool {
    let filter = match inputs.len() {
        1 => "[0:v]scale=640:360:force_original_aspect_ratio=increase,crop=640:360[v]",
        2 => "[0:v]scale=320:360:force_original_aspect_ratio=increase,crop=320:360[a];[1:v]scale=320:360:force_original_aspect_ratio=increase,crop=320:360[b];[a][b]hstack=inputs=2[v]",
        3 => "[0:v]scale=320:360:force_original_aspect_ratio=increase,crop=320:360[a];[1:v]scale=320:180:force_original_aspect_ratio=increase,crop=320:180[b];[2:v]scale=320:180:force_original_aspect_ratio=increase,crop=320:180[c];[b][c]vstack=inputs=2[r];[a][r]hstack=inputs=2[v]",
        _ => "[0:v]scale=320:180:force_original_aspect_ratio=increase,crop=320:180[a];[1:v]scale=320:180:force_original_aspect_ratio=increase,crop=320:180[b];[2:v]scale=320:180:force_original_aspect_ratio=increase,crop=320:180[c];[3:v]scale=320:180:force_original_aspect_ratio=increase,crop=320:180[d];[a][b]hstack=inputs=2[top];[c][d]hstack=inputs=2[bot];[top][bot]vstack=inputs=2[v]",
    };

    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-hide_banner").arg("-loglevel").arg("error").arg("-y");
    for p in inputs.iter().take(4) {
        cmd.arg("-i").arg(p);
    }
    cmd.arg("-filter_complex")
        .arg(filter)
        .arg("-map")
        .arg("[v]")
        .arg("-frames:v")
        .arg("1")
        .arg("-q:v")
        .arg("3")
        .arg(out_path);

    match tokio::time::timeout(Duration::from_secs(15), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => true,
        Ok(Ok(out)) => {
            tracing::warn!(
                stderr = %String::from_utf8_lossy(&out.stderr),
                "ffmpeg library collage generation failed"
            );
            false
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "failed to spawn ffmpeg for library collage");
            false
        }
        Err(_) => {
            tracing::warn!("ffmpeg library collage generation timed out");
            false
        }
    }
}

async fn serve_library_collage(state: &AppState, library_id: &str, head_only: bool) -> Response {
    let Some((tag, sources)) = library_cover_sources(state, library_id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let cache_name = format!("lib_{library_id}_{tag}.jpg");
    let cache_path = state.images_dir.join(&cache_name);
    if let Ok(bytes) = tokio::fs::read(&cache_path).await {
        if !bytes.is_empty() {
            return image_response(bytes, head_only);
        }
    }

    let mut input_paths: Vec<PathBuf> = Vec::new();
    let mut first_bytes: Option<Vec<u8>> = None;
    for src in &sources {
        if let Some((path, bytes)) =
            ensure_cached_media_image(state, &src.owner_id, &src.source, src.is_backdrop).await
        {
            if first_bytes.is_none() {
                first_bytes = Some(bytes);
            }
            input_paths.push(path);
        }
    }
    if input_paths.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }

    let tmp_path = state
        .images_dir
        .join(format!("lib_{library_id}_{tag}_{}.tmp.jpg", crate::util::now_unix()));
    if build_collage_ffmpeg(&input_paths, &tmp_path).await {
        if let Ok(bytes) = tokio::fs::read(&tmp_path).await {
            if !bytes.is_empty() {
                let _ = tokio::fs::rename(&tmp_path, &cache_path).await;
                cleanup_old_library_collages(&state.images_dir, library_id, &cache_name).await;
                return image_response(bytes, head_only);
            }
        }
        let _ = tokio::fs::remove_file(&tmp_path).await;
    }

    // Graceful fallback if ffmpeg is unavailable
    match first_bytes {
        Some(bytes) => image_response(bytes, head_only),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn get_image(
    State(state): State<Arc<AppState>>,
    Path((item_id, image_type)): Path<(String, String)>,
) -> Response {
    serve_image(&state, &item_id, &image_type, false).await
}

pub async fn get_image_head(
    State(state): State<Arc<AppState>>,
    Path((item_id, image_type)): Path<(String, String)>,
) -> Response {
    serve_image(&state, &item_id, &image_type, true).await
}

pub async fn get_image_indexed(
    State(state): State<Arc<AppState>>,
    Path((item_id, image_type, _index)): Path<(String, String, u32)>,
) -> Response {
    serve_image(&state, &item_id, &image_type, false).await
}

pub async fn get_image_indexed_head(
    State(state): State<Arc<AppState>>,
    Path((item_id, image_type, _index)): Path<(String, String, u32)>,
) -> Response {
    serve_image(&state, &item_id, &image_type, true).await
}

async fn serve_image(state: &AppState, item_id: &str, image_type: &str, head_only: bool) -> Response {
    let norm_id = item_id.replace('-', "");
    let item_id = norm_id.as_str();
    let kind = image_type.to_ascii_lowercase();
    let is_backdrop = kind == "backdrop" || kind == "thumb";
    let row: Option<(Option<String>, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT poster_source, backdrop_source, season_id, series_id FROM media_items WHERE id = ?",
        )
        .bind(item_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);

    let Some((poster, backdrop, season_id, series_id)) = row else {
        // Check if this is a library (CollectionFolder) thumbnail request
        let lib_exists: Option<(String,)> =
            sqlx::query_as("SELECT id FROM libraries WHERE id = ?")
                .bind(item_id)
                .fetch_optional(&state.db)
                .await
                .unwrap_or(None);
        if let Some((lib_id,)) = lib_exists {
            return serve_library_collage(state, &lib_id, head_only).await;
        }
        return StatusCode::NOT_FOUND.into_response();
    };

    // Resolve image with inheritance:
    // - Primary:  Episode -> Season -> Series; Season -> Series
    // - Backdrop: Episode/Season -> Series
    let mut resolved: Option<(String, String)> = if is_backdrop {
        backdrop.map(|s| (item_id.to_string(), s))
    } else {
        poster.map(|s| (item_id.to_string(), s))
    };

    if resolved.is_none() && !is_backdrop {
        if let Some(se_id) = season_id.as_deref().filter(|s| !s.is_empty() && *s != item_id) {
            let p: Option<(Option<String>,)> =
                sqlx::query_as("SELECT poster_source FROM media_items WHERE id = ?")
                    .bind(se_id)
                    .fetch_optional(&state.db)
                    .await
                    .unwrap_or(None);
            if let Some((Some(src),)) = p {
                resolved = Some((se_id.to_string(), src));
            }
        }
    }

    if resolved.is_none() {
        if let Some(s_id) = series_id.as_deref().filter(|s| !s.is_empty() && *s != item_id) {
            let p: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT poster_source, backdrop_source FROM media_items WHERE id = ?",
            )
            .bind(s_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
            if let Some((sp, sb)) = p {
                let src = if is_backdrop { sb } else { sp };
                if let Some(s) = src {
                    resolved = Some((s_id.to_string(), s));
                }
            }
        }
    }

    let Some((owner_id, source)) = resolved else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let Some((_, bytes)) = ensure_cached_media_image(state, &owner_id, &source, is_backdrop).await else {
        return StatusCode::NOT_FOUND.into_response();
    };

    image_response(bytes, head_only)
}
