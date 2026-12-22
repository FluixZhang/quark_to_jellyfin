use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::models::MediaItemRow;
use crate::state::AppState;
use crate::tasks::{fail_task, finish_task, log_task, start_task, update_progress};
use crate::util::{file_ext, new_id};

const OS_API_BASE: &str = "https://api.opensubtitles.com/api/v1";
const OS_USER_AGENT: &str = "QuarkJellyfin v0.1.0";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleSearchResult {
    pub file_id: i64,
    pub file_name: String,
    pub language: String,
    pub download_count: i64,
    pub release: String,
    pub fps: Option<f64>,
    pub hearing_impaired: bool,
    pub ai_translated: bool,
    pub from_trusted: bool,
}

fn base_headers(api_key: &str, bearer: Option<&str>) -> anyhow::Result<HeaderMap> {
    if api_key.trim().is_empty() {
        bail!("OpenSubtitles API Key 未配置");
    }
    let mut h = HeaderMap::new();
    h.insert("Api-Key", HeaderValue::from_str(api_key.trim())?);
    h.insert(USER_AGENT, HeaderValue::from_static(OS_USER_AGENT));
    h.insert(ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(tok) = bearer.filter(|s| !s.is_empty()) {
        h.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {tok}"))?);
    }
    Ok(h)
}

async fn login_if_configured(state: &AppState, api_key: &str, user: &str, pass: &str) -> Option<String> {
    if user.trim().is_empty() || pass.trim().is_empty() {
        return None;
    }
    let mut h = base_headers(api_key, None).ok()?;
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let resp = state
        .http
        .post(format!("{OS_API_BASE}/login"))
        .headers(h)
        .json(&serde_json::json!({ "username": user.trim(), "password": pass.trim() }))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        tracing::warn!("OpenSubtitles login failed: http {}", resp.status());
        return None;
    }
    let val: Value = resp.json().await.ok()?;
    val.get("token").and_then(|v| v.as_str()).map(|s| s.to_string())
}

pub async fn search_for_item(
    state: &AppState,
    item: &MediaItemRow,
    query_override: Option<&str>,
    languages_override: Option<&str>,
) -> anyhow::Result<Vec<SubtitleSearchResult>> {
    let s = state.settings_snapshot().await;
    let langs = languages_override
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .unwrap_or(s.opensubtitles_languages.trim());
    let headers = base_headers(&s.opensubtitles_api_key, None)?;

    let mut params: Vec<(&str, String)> = vec![("order_by", "download_count".to_string())];
    if !langs.is_empty() {
        params.push(("languages", langs.to_string()));
    }

    if let Some(q) = query_override.map(str::trim).filter(|x| !x.is_empty()) {
        params.push(("query", q.to_string()));
        if item.item_type == "Episode" {
            if let Some(sn) = item.season_number {
                params.push(("season_number", sn.to_string()));
            }
            if let Some(en) = item.episode_number {
                params.push(("episode_number", en.to_string()));
            }
        }
    } else if item.item_type == "Episode" {
        let mut used_tmdb = false;
        if let Some(ref sid) = item.series_id {
            let parent_tmdb: Option<(Option<String>, String)> = sqlx::query_as(
                "SELECT tmdb_id, name FROM media_items WHERE id = ?",
            )
            .bind(sid)
            .fetch_optional(&state.db)
            .await?;
            if let Some((Some(ptmdb), _)) = parent_tmdb {
                if !ptmdb.is_empty() {
                    params.push(("parent_tmdb_id", ptmdb));
                    used_tmdb = true;
                }
            }
        }
        if !used_tmdb {
            let stem = crate::util::file_stem(
                item.virtual_path.rsplit('/').next().unwrap_or(&item.name),
            );
            params.push(("query", stem.to_string()));
        }
        if let Some(sn) = item.season_number {
            params.push(("season_number", sn.to_string()));
        }
        if let Some(en) = item.episode_number {
            params.push(("episode_number", en.to_string()));
        }
    } else {
        // Movie
        if let Some(ref tmdb) = item.tmdb_id.as_deref().filter(|x| !x.is_empty()) {
            params.push(("tmdb_id", (*tmdb).to_string()));
        } else {
            params.push(("query", item.name.clone()));
            if let Some(y) = item.year {
                params.push(("year", y.to_string()));
            }
        }
    }

    let resp = state
        .http
        .get(format!("{OS_API_BASE}/subtitles"))
        .headers(headers)
        .query(&params)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("failed to call OpenSubtitles search")?;

    let status = resp.status();
    if !status.is_success() {
        let txt = resp.text().await.unwrap_or_default();
        bail!("OpenSubtitles 搜索失败 (HTTP {status}): {txt}");
    }
    let val: Value = resp.json().await.context("decode OpenSubtitles search")?;
    let mut out = Vec::new();
    if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        for row in arr.iter().take(30) {
            let Some(attr) = row.get("attributes") else {
                continue;
            };
            let Some(file) = attr.get("files").and_then(|v| v.as_array()).and_then(|a| a.first()) else {
                continue;
            };
            let Some(file_id) = file.get("file_id").and_then(|v| v.as_i64()) else {
                continue;
            };
            let file_name = file
                .get("file_name")
                .and_then(|v| v.as_str())
                .unwrap_or("subtitle.srt")
                .to_string();
            out.push(SubtitleSearchResult {
                file_id,
                file_name,
                language: attr
                    .get("language")
                    .and_then(|v| v.as_str())
                    .unwrap_or("und")
                    .to_string(),
                download_count: attr
                    .get("download_count")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                release: attr
                    .get("release")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                fps: attr.get("fps").and_then(|v| v.as_f64()),
                hearing_impaired: attr
                    .get("hearing_impaired")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                ai_translated: attr
                    .get("ai_translated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                from_trusted: attr
                    .get("from_trusted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            });
        }
    }
    Ok(out)
}

pub async fn download_and_attach(
    state: &AppState,
    item_id: &str,
    file_id: i64,
    language: &str,
    hint_file_name: &str,
) -> anyhow::Result<(String, Option<i64>)> {
    let s = state.settings_snapshot().await;
    let bearer = login_if_configured(
        state,
        &s.opensubtitles_api_key,
        &s.opensubtitles_username,
        &s.opensubtitles_password,
    )
    .await;
    let mut headers = base_headers(&s.opensubtitles_api_key, bearer.as_deref())?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    let resp = state
        .http
        .post(format!("{OS_API_BASE}/download"))
        .headers(headers)
        .json(&serde_json::json!({ "file_id": file_id }))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("failed to request OpenSubtitles download link")?;

    let status = resp.status();
    if !status.is_success() {
        let txt = resp.text().await.unwrap_or_default();
        bail!("OpenSubtitles 下载授权失败 (HTTP {status}): {txt}");
    }
    let val: Value = resp.json().await?;
    let link = val
        .get("link")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("OpenSubtitles 未返回下载链接"))?;
    let remaining = val.get("remaining").and_then(|v| v.as_i64());
    let actual_name = val
        .get("file_name")
        .and_then(|v| v.as_str())
        .filter(|x| !x.is_empty())
        .unwrap_or(hint_file_name);

    let bytes = state
        .http
        .get(link)
        .timeout(Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;

    let codec = file_ext(actual_name)
        .filter(|e| matches!(e.as_str(), "srt" | "ass" | "ssa" | "vtt" | "sub"))
        .unwrap_or_else(|| "srt".to_string());

    let max_idx: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(stream_index), 49) FROM media_subtitles WHERE item_id = ?",
    )
    .bind(item_id)
    .fetch_one(&state.db)
    .await
    .unwrap_or(49);
    let next_idx = max_idx + 1;

    tokio::fs::create_dir_all(&state.subtitles_dir).await?;
    let local_name = format!("{item_id}_{next_idx}.{codec}");
    let disk_path = state.subtitles_dir.join(&local_name);
    tokio::fs::write(&disk_path, &bytes).await?;

    let lang_iso = map_os_lang(language);
    let title = format!("{} (OpenSubtitles)", lang_label(language));
    let sub_id = new_id();
    sqlx::query(
        "INSERT INTO media_subtitles (id, item_id, stream_index, quark_fid, file_name, language, title, codec, is_default)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0)",
    )
    .bind(&sub_id)
    .bind(item_id)
    .bind(next_idx)
    .bind(format!("local:{local_name}"))
    .bind(actual_name)
    .bind(lang_iso)
    .bind(title)
    .bind(&codec)
    .execute(&state.db)
    .await?;

    Ok((sub_id, remaining))
}

pub fn spawn_auto_fetch_for_item(state: Arc<AppState>, target_id: String, trigger: String) {
    tokio::spawn(async move {
        let s = state.settings_snapshot().await;
        if s.opensubtitles_api_key.trim().is_empty() {
            return;
        }
        let target: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
            .bind(&target_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
        let Some(target) = target else {
            return;
        };

        let items: Vec<MediaItemRow> = match target.item_type.as_str() {
            "Series" => sqlx::query_as(
                "SELECT * FROM media_items WHERE series_id = ? AND item_type = 'Episode'
                 ORDER BY COALESCE(season_number,1) ASC, COALESCE(episode_number,9999) ASC",
            )
            .bind(&target.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default(),
            "Season" => sqlx::query_as(
                "SELECT * FROM media_items WHERE season_id = ? AND item_type = 'Episode'
                 ORDER BY COALESCE(episode_number,9999) ASC",
            )
            .bind(&target.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default(),
            _ => vec![target.clone()],
        };

        run_subtitle_batch(
            &state,
            items,
            format!("拉取字幕「{}」", target.name),
            &trigger,
        )
        .await;
    });
}

pub fn spawn_fetch_all_subtitles(
    state: Arc<AppState>,
    library_id: Option<String>,
    library_name: Option<String>,
    trigger: String,
) {
    tokio::spawn(async move {
        let s = state.settings_snapshot().await;
        if s.opensubtitles_api_key.trim().is_empty() {
            return;
        }
        let items: Vec<MediaItemRow> = match library_id.as_deref().filter(|id| !id.is_empty()) {
            Some(lid) => sqlx::query_as(
                "SELECT * FROM media_items
                 WHERE library_id = ? AND item_type IN ('Episode', 'Movie') AND quark_fid IS NOT NULL
                 ORDER BY virtual_path ASC",
            )
            .bind(lid)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default(),
            None => sqlx::query_as(
                "SELECT * FROM media_items
                 WHERE item_type IN ('Episode', 'Movie') AND quark_fid IS NOT NULL
                 ORDER BY virtual_path ASC",
            )
            .fetch_all(&state.db)
            .await
            .unwrap_or_default(),
        };
        let label = library_name
            .filter(|n| !n.trim().is_empty())
            .map(|n| format!("批量拉取字幕「{n}」"))
            .unwrap_or_else(|| "批量拉取全部字幕".to_string());
        run_subtitle_batch(&state, items, label, &trigger).await;
    });
}

async fn run_subtitle_batch(
    state: &Arc<AppState>,
    items: Vec<MediaItemRow>,
    title_prefix: String,
    trigger: &str,
) {
    if items.is_empty() {
        return;
    }
    let total = items.len() as i64;
    let tid = start_task(
        state,
        "subtitle",
        format!("{title_prefix} ({total} 项)"),
        trigger,
        total,
    )
    .await;

        let mut downloaded = 0i64;
        let mut skipped = 0i64;
        let mut failed = 0i64;

        for (i, it) in items.iter().enumerate() {
            if state.tasks.is_cancelled(&tid).await {
                state.tasks.clear_flag(&tid).await;
                return;
            }
            let cur = (i as i64) + 1;
            let has_sub: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM media_subtitles WHERE item_id = ?")
                    .bind(&it.id)
                    .fetch_one(&state.db)
                    .await
                    .unwrap_or(0);
            if has_sub > 0 {
                skipped += 1;
                update_progress(state, &tid, cur, total, format!("跳过已有字幕: {}", it.name)).await;
                continue;
            }

            update_progress(state, &tid, cur - 1, total, format!("搜索字幕: {}", it.name)).await;
            match search_for_item(state, it, None, None).await {
                Ok(results) => {
                    if let Some(best) = results.first() {
                        match download_and_attach(state, &it.id, best.file_id, &best.language, &best.file_name).await {
                            Ok((_, rem)) => {
                                downloaded += 1;
                                log_task(
                                    state,
                                    &tid,
                                    "info",
                                    format!(
                                        "「{}」已下载字幕 {} ({}{})",
                                        it.name,
                                        best.file_name,
                                        best.language,
                                        rem.map(|r| format!(", 剩余额度 {r}")).unwrap_or_default()
                                    ),
                                )
                                .await;
                            }
                            Err(e) => {
                                failed += 1;
                                log_task(state, &tid, "error", format!("「{}」下载失败: {e}", it.name)).await;
                                if e.to_string().contains("406") || e.to_string().contains("429") {
                                    fail_task(state, &tid, "OpenSubtitles 额度不足或触发限流，已提前停止").await;
                                    return;
                                }
                            }
                        }
                    } else {
                        skipped += 1;
                        log_task(state, &tid, "warn", format!("「{}」未找到匹配字幕", it.name)).await;
                    }
                }
                Err(e) => {
                    failed += 1;
                    log_task(state, &tid, "error", format!("「{}」搜索失败: {e}", it.name)).await;
                }
            }
            update_progress(state, &tid, cur, total, format!("处理完成 ({cur}/{total})")).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        finish_task(
            state,
            &tid,
            format!("下载 {downloaded}, 跳过 {skipped}, 失败 {failed}"),
        )
        .await;
}

fn map_os_lang(code: &str) -> &'static str {
    match code.to_ascii_lowercase().as_str() {
        "zh-cn" | "zh-tw" | "ze" | "zh" => "chi",
        "en" => "eng",
        "ja" => "jpn",
        "ko" => "kor",
        "fr" => "fre",
        "de" => "ger",
        "es" => "spa",
        _ => "und",
    }
}

fn lang_label(code: &str) -> &str {
    match code.to_ascii_lowercase().as_str() {
        "zh-cn" => "简体中文",
        "zh-tw" => "繁體中文",
        "ze" => "中英双语",
        "en" => "English",
        "ja" => "日本語",
        "ko" => "한국어",
        _ => code,
    }
}
