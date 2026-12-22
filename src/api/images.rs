use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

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

    let cache_name = format!(
        "{}_{}.img",
        owner_id,
        if is_backdrop { "backdrop" } else { "primary" }
    );
    let cache_path = state.images_dir.join(&cache_name);

    let bytes = if let Ok(data) = tokio::fs::read(&cache_path).await {
        data
    } else {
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
            return StatusCode::NOT_FOUND.into_response();
        };

        match fetched {
            Ok(data) if !data.is_empty() => {
                let _ = tokio::fs::write(&cache_path, &data).await;
                data
            }
            _ => return StatusCode::NOT_FOUND.into_response(),
        }
    };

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
