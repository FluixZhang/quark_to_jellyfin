use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::db::models::MediaItemRow;
use crate::library::parser::{extract_folder_season_hint, search_title_candidates};
use crate::state::AppState;
use crate::tasks::{fail_task, finish_task, log_task, start_task, update_progress};
use crate::util::{now_unix, stable_uuid};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmdbSearchResult {
    pub id: i64,
    pub title: String,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub release_date: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub media_type: String, // "movie" | "tv"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmdbSeasonInfo {
    pub season_number: i64,
    pub name: String,
    pub air_date: Option<String>,
    pub episode_count: i64,
    pub poster_path: Option<String>,
    pub overview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmdbEpisodeInfo {
    pub episode_number: i64,
    pub name: String,
    pub overview: Option<String>,
    pub air_date: Option<String>,
    pub still_path: Option<String>,
}

pub fn spawn_scrape_worker(state: Arc<AppState>) {
    tokio::spawn(async move {
        loop {
            state.scrape_notify.notified().await;
            let pending_items: Vec<MediaItemRow> = sqlx::query_as(
                "SELECT * FROM media_items
                 WHERE scrape_status = 'pending' AND metadata_locked = 0
                   AND item_type IN ('Series', 'Movie')
                 ORDER BY updated_at DESC",
            )
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();

            if pending_items.is_empty() {
                let _ = sqlx::query(
                    "UPDATE media_items SET scrape_status='done' WHERE scrape_status='pending' AND item_type='Episode'",
                )
                .execute(&state.db)
                .await;
                continue;
            }

            let total = pending_items.len() as i64;
            let task_id = start_task(
                &state,
                "scrape",
                format!("元数据刮削 ({total} 项)"),
                "auto",
                total,
            )
            .await;

            let mut ok_count = 0i64;
            let mut fail_count = 0i64;
            let mut skip_count = 0i64;
            let mut cancelled = false;

            for (idx, item) in pending_items.iter().enumerate() {
                if state.tasks.is_cancelled(&task_id).await {
                    cancelled = true;
                    break;
                }
                let cur = (idx as i64) + 1;
                update_progress(
                    &state,
                    &task_id,
                    cur - 1,
                    total,
                    format!("正在刮削 ({cur}/{total}): {}", item.name),
                )
                .await;

                match scrape_item(&state, item, Some(&task_id)).await {
                    Ok(true) => ok_count += 1,
                    Ok(false) => skip_count += 1,
                    Err(e) => {
                        fail_count += 1;
                        log_task(
                            &state,
                            &task_id,
                            "error",
                            format!("「{}」刮削失败: {e}", item.name),
                        )
                        .await;
                        let _ = sqlx::query(
                            "UPDATE media_items SET scrape_status='failed', updated_at=? WHERE id=?",
                        )
                        .bind(now_unix())
                        .bind(&item.id)
                        .execute(&state.db)
                        .await;
                    }
                }
                update_progress(
                    &state,
                    &task_id,
                    cur,
                    total,
                    format!("已完成 ({cur}/{total}): {}", item.name),
                )
                .await;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }

            let _ = sqlx::query(
                "UPDATE media_items SET scrape_status='done' WHERE scrape_status='pending' AND item_type='Episode'",
            )
            .execute(&state.db)
            .await;

            if cancelled {
                state.tasks.clear_flag(&task_id).await;
            } else if fail_count > 0 && ok_count == 0 {
                fail_task(
                    &state,
                    &task_id,
                    format!("全部失败 ({fail_count} 失败, {skip_count} 跳过)"),
                )
                .await;
            } else {
                finish_task(
                    &state,
                    &task_id,
                    format!("成功 {ok_count}, 跳过/未匹配 {skip_count}, 失败 {fail_count}"),
                )
                .await;
            }
        }
    });
}

async fn scrape_item(
    state: &Arc<AppState>,
    item: &MediaItemRow,
    task_id: Option<&str>,
) -> anyhow::Result<bool> {
    // 1. Check NFO if present
    if let Some(nfo_fid) = &item.nfo_fid {
        if let Ok((bytes, _)) = state.quark.download_small_bytes(nfo_fid, 512 * 1024).await {
            if let Ok(text) = String::from_utf8(bytes) {
                apply_nfo(state, item, &text).await?;
                if let Some(tid) = task_id {
                    log_task(state, tid, "info", format!("「{}」已从本地 .nfo 读取元数据", item.name)).await;
                }
                return Ok(true);
            }
        }
    }

    // 2. Check TMDB API Key
    let settings = state.settings_snapshot().await;
    let api_key = settings.tmdb_api_key.trim();
    if api_key.is_empty() {
        sqlx::query("UPDATE media_items SET scrape_status='done' WHERE id=?")
            .bind(&item.id)
            .execute(&state.db)
            .await?;
        if let Some(tid) = task_id {
            log_task(state, tid, "warn", "未配置 TMDB API Key，跳过在线刮削").await;
        }
        return Ok(false);
    }

    let media_type = if item.item_type == "Series" {
        "tv"
    } else {
        "movie"
    };
    let folder_name = if media_type == "tv" {
        item.virtual_path
            .trim_matches('/')
            .split('/')
            .next_back()
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.name)
    } else {
        crate::util::file_stem(
            item.virtual_path
                .trim_matches('/')
                .split('/')
                .next_back()
                .unwrap_or(&item.name),
        )
    };
    let season_hint = if media_type == "tv" {
        extract_folder_season_hint(folder_name).or_else(|| extract_folder_season_hint(&item.name))
    } else {
        None
    };

    let tmdb_id = if let Some(id) = item.tmdb_id.as_deref().filter(|s| !s.is_empty()) {
        id.to_string()
    } else {
        let mut candidates = search_title_candidates(folder_name);
        if !item.name.trim().is_empty()
            && !candidates.iter().any(|c| c.eq_ignore_ascii_case(item.name.trim()))
        {
            candidates.push(item.name.trim().to_string());
        }
        if let Some(tid) = task_id {
            log_task(
                state,
                tid,
                "info",
                format!(
                    "「{}」开始搜索 TMDB ({})，候选词: {:?}，年份: {:?}，目录季号线索: {:?}",
                    item.name, media_type, candidates, item.year, season_hint
                ),
            )
            .await;
        }

        // For TV sequels (season_hint >= 2), don't filter by first_air_date_year because
        // folder year (e.g. 2008) is that season's year, not Season 1's premiere year (2004).
        let search_year = if media_type == "tv" && season_hint.unwrap_or(1) >= 2 {
            None
        } else {
            item.year
        };

        let mut best: Option<(i64, String, i64)> = None;
        for cand in &candidates {
            let mut results = search_tmdb(
                state,
                media_type,
                cand,
                search_year,
                api_key,
                &settings.tmdb_base_url,
            )
            .await
            .unwrap_or_default();
            if results.is_empty() && search_year.is_some() {
                results = search_tmdb(
                    state,
                    media_type,
                    cand,
                    None,
                    api_key,
                    &settings.tmdb_base_url,
                )
                .await
                .unwrap_or_default();
            }
            for r in results {
                let score = score_search_result(&r, cand, item.year, season_hint);
                if best.as_ref().is_none_or(|(_, _, bs)| score > *bs) {
                    best = Some((r.id, r.title.clone(), score));
                }
            }
            if best.as_ref().is_some_and(|(_, _, s)| *s >= 10) {
                break;
            }
        }

        match best {
            Some((id, title, score)) => {
                if let Some(tid) = task_id {
                    log_task(
                        state,
                        tid,
                        "info",
                        format!("「{}」命中 TMDB #{id} ({title})，匹配置信分={score}", item.name),
                    )
                    .await;
                }
                id.to_string()
            }
            None => {
                sqlx::query("UPDATE media_items SET scrape_status='done' WHERE id=?")
                    .bind(&item.id)
                    .execute(&state.db)
                    .await?;
                if let Some(tid) = task_id {
                    log_task(state, tid, "warn", format!("「{}」在 TMDB 未找到匹配结果", item.name)).await;
                }
                return Ok(false);
            }
        }
    };

    bind_tmdb(state, &item.id, media_type, &tmdb_id, false, None, task_id).await?;
    Ok(true)
}

fn score_search_result(
    r: &TmdbSearchResult,
    cand: &str,
    folder_year: Option<i64>,
    season_hint: Option<i64>,
) -> i64 {
    let mut score = 0i64;
    let c_low = cand.trim().to_ascii_lowercase();
    let t_low = r.title.trim().to_ascii_lowercase();
    let o_low = r
        .original_title
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    if t_low == c_low || o_low == c_low {
        score += 10;
    } else if t_low.contains(&c_low) || c_low.contains(&t_low) {
        score += 5;
    }
    if let (Some(fy), Some(rd)) = (folder_year, r.release_date.as_deref()) {
        if let Some(ry) = rd.get(..4).and_then(|y| y.parse::<i64>().ok()) {
            if ry == fy {
                score += if season_hint.unwrap_or(1) >= 2 { 2 } else { 6 };
            } else if season_hint.unwrap_or(1) >= 2 && ry < fy && fy - ry <= 15 {
                // Earlier premiere year is expected for sequel seasons
                score += 4;
            } else if (ry - fy).abs() <= 1 {
                score += 3;
            }
        }
    }
    score
}

pub async fn search_tmdb(
    state: &AppState,
    media_type: &str,
    query: &str,
    year: Option<i64>,
    api_key: &str,
    base_url: &str,
) -> anyhow::Result<Vec<TmdbSearchResult>> {
    let url = format!("{}/search/{media_type}", base_url.trim_end_matches('/'));
    let mut params = vec![
        ("api_key", api_key.to_string()),
        ("query", query.to_string()),
        ("language", "zh-CN".to_string()),
    ];
    if let Some(y) = year {
        let key = if media_type == "tv" {
            "first_air_date_year"
        } else {
            "year"
        };
        params.push((key, y.to_string()));
    }
    let resp: serde_json::Value = state
        .http
        .get(&url)
        .query(&params)
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let mut out = Vec::new();
    if let Some(arr) = resp.get("results").and_then(|v| v.as_array()) {
        for r in arr.iter().take(10) {
            let Some(id) = r.get("id").and_then(|v| v.as_i64()) else {
                continue;
            };
            let title = r
                .get("name")
                .or_else(|| r.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let original_title = r
                .get("original_name")
                .or_else(|| r.get("original_title"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let release_date = r
                .get("first_air_date")
                .or_else(|| r.get("release_date"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            out.push(TmdbSearchResult {
                id,
                title,
                original_title,
                overview: r
                    .get("overview")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                release_date,
                poster_path: r
                    .get("poster_path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                backdrop_path: r
                    .get("backdrop_path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                media_type: media_type.to_string(),
            });
        }
    }
    Ok(out)
}

pub async fn fetch_tv_seasons(
    state: &AppState,
    tmdb_id: &str,
) -> anyhow::Result<Vec<TmdbSeasonInfo>> {
    let settings = state.settings_snapshot().await;
    let api_key = settings.tmdb_api_key.trim();
    if api_key.is_empty() {
        anyhow::bail!("TMDB API key is not configured");
    }
    let url = format!("{}/tv/{tmdb_id}", settings.tmdb_base_url.trim_end_matches('/'));
    let resp: serde_json::Value = state
        .http
        .get(&url)
        .query(&[("api_key", api_key), ("language", "zh-CN")])
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(parse_seasons_from_tv_json(&resp))
}

pub async fn fetch_tv_season_episodes(
    state: &AppState,
    tmdb_id: &str,
    season_number: i64,
) -> anyhow::Result<Vec<TmdbEpisodeInfo>> {
    let settings = state.settings_snapshot().await;
    let api_key = settings.tmdb_api_key.trim();
    if api_key.is_empty() {
        anyhow::bail!("TMDB API key is not configured");
    }
    let url = format!(
        "{}/tv/{tmdb_id}/season/{season_number}",
        settings.tmdb_base_url.trim_end_matches('/')
    );
    let resp: serde_json::Value = state
        .http
        .get(&url)
        .query(&[("api_key", api_key), ("language", "zh-CN")])
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut out = Vec::new();
    if let Some(arr) = resp.get("episodes").and_then(|v| v.as_array()) {
        for e in arr {
            let Some(en) = e.get("episode_number").and_then(|v| v.as_i64()) else {
                continue;
            };
            out.push(TmdbEpisodeInfo {
                episode_number: en,
                name: e.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                overview: e
                    .get("overview")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string()),
                air_date: e
                    .get("air_date")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string()),
                still_path: e
                    .get("still_path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
            });
        }
    }
    Ok(out)
}

fn parse_seasons_from_tv_json(resp: &serde_json::Value) -> Vec<TmdbSeasonInfo> {
    let mut out = Vec::new();
    if let Some(arr) = resp.get("seasons").and_then(|v| v.as_array()) {
        for s in arr {
            let Some(sn) = s.get("season_number").and_then(|v| v.as_i64()) else {
                continue;
            };
            out.push(TmdbSeasonInfo {
                season_number: sn,
                name: s
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                air_date: s
                    .get("air_date")
                    .and_then(|v| v.as_str())
                    .filter(|x| !x.is_empty())
                    .map(|x| x.to_string()),
                episode_count: s.get("episode_count").and_then(|v| v.as_i64()).unwrap_or(0),
                poster_path: s
                    .get("poster_path")
                    .and_then(|v| v.as_str())
                    .map(|x| x.to_string()),
                overview: s
                    .get("overview")
                    .and_then(|v| v.as_str())
                    .filter(|x| !x.is_empty())
                    .map(|x| x.to_string()),
            });
        }
    }
    out
}

/// Multi-signal season inference when all local episodes of a folder sit in a single season.
pub fn infer_target_season(
    folder_name: &str,
    folder_year: Option<i64>,
    local_ep_count: i64,
    seasons: &[TmdbSeasonInfo],
) -> Option<(i64, String)> {
    let hint = extract_folder_season_hint(folder_name);
    let mut scored: Vec<(i64, i64, String)> = Vec::new();
    for s in seasons {
        let mut score = 0i64;
        let mut reasons = Vec::new();
        if let (Some(fy), Some(ad)) = (folder_year, s.air_date.as_deref()) {
            if ad.get(..4).and_then(|y| y.parse::<i64>().ok()) == Some(fy) {
                score += 5;
                reasons.push(format!("年份匹配 {fy}"));
            }
        }
        if s.episode_count > 0 && local_ep_count > 0 {
            if s.episode_count == local_ep_count {
                score += 4;
                reasons.push(format!("集数精确匹配 {local_ep_count}"));
            } else if (s.episode_count - local_ep_count).abs() <= 2 {
                score += 2;
                reasons.push(format!("集数接近 {local_ep_count}≈{}", s.episode_count));
            }
        }
        if hint == Some(s.season_number) {
            score += 4;
            reasons.push(format!("目录季号线索 S{:02}", s.season_number));
        }
        scored.push((s.season_number, score, reasons.join(" + ")));
    }
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let (best_sn, best_score, best_reason) = scored.first()?.clone();
    let s1_score = scored
        .iter()
        .find(|(sn, _, _)| *sn == 1)
        .map(|(_, sc, _)| *sc)
        .unwrap_or(0);
    if best_sn != 1 && best_score >= 6 && best_score >= s1_score + 3 {
        Some((best_sn, format!("{best_reason} (得分 {best_score} vs S01 {s1_score})")))
    } else {
        None
    }
}

/// Move episodes of a series to `to_season`, ensuring the Season container exists and pruning empty ones.
pub async fn remap_series_season(
    state: &Arc<AppState>,
    series_id: &str,
    from_season: Option<i64>,
    to_season: i64,
    task_id: Option<&str>,
) -> anyhow::Result<u64> {
    let series: MediaItemRow = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(series_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("series not found"))?;

    let new_season_id = stable_uuid("qtj", &format!("season:{series_id}:{to_season}"));
    let now = now_unix();
    let s_name = if to_season == 0 {
        "特别篇".to_string()
    } else {
        format!("第 {to_season} 季")
    };
    let sort_name = format!("{to_season:04}");
    let vpath = format!("/{}/Season {:02}", series.name, to_season);

    sqlx::query(
        "INSERT INTO media_items (
            id, library_id, parent_id, series_id, item_type, name, sort_name,
            season_number, virtual_path, scrape_status, scan_generation, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'Season', ?, ?, ?, ?, 'done', ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET updated_at = excluded.updated_at",
    )
    .bind(&new_season_id)
    .bind(&series.library_id)
    .bind(series_id)
    .bind(series_id)
    .bind(&s_name)
    .bind(&sort_name)
    .bind(to_season)
    .bind(&vpath)
    .bind(series.scan_generation)
    .bind(now)
    .bind(now)
    .execute(&state.db)
    .await?;

    let res = if let Some(fs) = from_season {
        sqlx::query(
            "UPDATE media_items SET season_id = ?, parent_id = ?, season_number = ?,
             sort_name = printf('S%02dE%04d', ?, COALESCE(episode_number, 9999)), updated_at = ?
             WHERE series_id = ? AND item_type = 'Episode' AND season_number = ?",
        )
        .bind(&new_season_id)
        .bind(&new_season_id)
        .bind(to_season)
        .bind(to_season)
        .bind(now)
        .bind(series_id)
        .bind(fs)
        .execute(&state.db)
        .await?
    } else {
        sqlx::query(
            "UPDATE media_items SET season_id = ?, parent_id = ?, season_number = ?,
             sort_name = printf('S%02dE%04d', ?, COALESCE(episode_number, 9999)), updated_at = ?
             WHERE series_id = ? AND item_type = 'Episode'",
        )
        .bind(&new_season_id)
        .bind(&new_season_id)
        .bind(to_season)
        .bind(to_season)
        .bind(now)
        .bind(series_id)
        .execute(&state.db)
        .await?
    };

    // Prune empty seasons
    sqlx::query(
        "DELETE FROM media_items WHERE series_id = ? AND item_type = 'Season'
         AND NOT EXISTS (SELECT 1 FROM media_items c WHERE c.season_id = media_items.id AND c.item_type = 'Episode')",
    )
    .bind(series_id)
    .execute(&state.db)
    .await?;

    let moved = res.rows_affected();
    if let Some(tid) = task_id {
        log_task(
            state,
            tid,
            "info",
            format!("「{}」已将 {moved} 集重新映射为第 {to_season} 季", series.name),
        )
        .await;
    }
    Ok(moved)
}

pub async fn bind_tmdb(
    state: &Arc<AppState>,
    item_id: &str,
    media_type: &str,
    tmdb_id: &str,
    lock_metadata: bool,
    season_override: Option<i64>,
    task_id: Option<&str>,
) -> anyhow::Result<()> {
    let settings = state.settings_snapshot().await;
    let api_key = settings.tmdb_api_key.trim();
    if api_key.is_empty() {
        anyhow::bail!("TMDB API key is not configured");
    }
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(item_id)
        .fetch_optional(&state.db)
        .await?;

    let url = format!(
        "{}/{media_type}/{tmdb_id}",
        settings.tmdb_base_url.trim_end_matches('/')
    );
    let resp: serde_json::Value = state
        .http
        .get(&url)
        .query(&[("api_key", api_key), ("language", "zh-CN")])
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let title = resp
        .get("name")
        .or_else(|| resp.get("title"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let orig = resp
        .get("original_name")
        .or_else(|| resp.get("original_title"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let overview = resp
        .get("overview")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let date = resp
        .get("first_air_date")
        .or_else(|| resp.get("release_date"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let year: Option<i64> = date.and_then(|d| d.get(..4)).and_then(|y| y.parse().ok());
    let poster = resp
        .get("poster_path")
        .and_then(|v| v.as_str())
        .map(|p| format!("tmdb:{p}"));
    let backdrop = resp
        .get("backdrop_path")
        .and_then(|v| v.as_str())
        .map(|p| format!("tmdb:{p}"));

    let status = if lock_metadata { "locked" } else { "done" };
    sqlx::query(
        "UPDATE media_items SET
            tmdb_id = ?, name = COALESCE(?, name), original_title = COALESCE(?, original_title),
            overview = COALESCE(?, overview), premiere_date = COALESCE(?, premiere_date),
            year = COALESCE(?, year), poster_source = COALESCE(?, poster_source),
            backdrop_source = COALESCE(?, backdrop_source),
            metadata_locked = ?, scrape_status = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(tmdb_id)
    .bind(title)
    .bind(orig)
    .bind(overview)
    .bind(date)
    .bind(year)
    .bind(poster)
    .bind(backdrop)
    .bind(if lock_metadata { 1 } else { 0 })
    .bind(status)
    .bind(now_unix())
    .bind(item_id)
    .execute(&state.db)
    .await?;

    if media_type == "tv" {
        let tmdb_seasons = parse_seasons_from_tv_json(&resp);

        // Apply explicit season override OR smart auto-inference when all episodes sit in S01
        if let Some(target_s) = season_override {
            remap_series_season(state, item_id, None, target_s, task_id).await?;
        } else if let Some(ref it) = item {
            let distinct_seasons: Vec<(i64,)> = sqlx::query_as(
                "SELECT DISTINCT COALESCE(season_number, 1) FROM media_items
                 WHERE series_id = ? AND item_type = 'Episode'",
            )
            .bind(item_id)
            .fetch_all(&state.db)
            .await?;
            if distinct_seasons.len() == 1 && distinct_seasons[0].0 == 1 {
                let ep_count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM media_items WHERE series_id = ? AND item_type = 'Episode'",
                )
                .bind(item_id)
                .fetch_one(&state.db)
                .await
                .unwrap_or(0);
                let folder_name = it
                    .virtual_path
                    .trim_matches('/')
                    .split('/')
                    .next_back()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&it.name);
                let (_, folder_year, _, _) = crate::library::parser::clean_title(folder_name);
                if let Some((inferred, reason)) =
                    infer_target_season(folder_name, folder_year.or(it.year), ep_count, &tmdb_seasons)
                {
                    if let Some(tid) = task_id {
                        log_task(
                            state,
                            tid,
                            "info",
                            format!("「{}」自动纠正季号: S01 → S{:02} ({reason})", it.name, inferred),
                        )
                        .await;
                    }
                    remap_series_season(state, item_id, Some(1), inferred, task_id).await?;
                }
            }
        }

        // Batch-fetch episode metadata per season (1 request per season)
        let seasons: Vec<(i64,)> = sqlx::query_as(
            "SELECT DISTINCT season_number FROM media_items
             WHERE series_id = ? AND item_type = 'Episode' AND season_number IS NOT NULL",
        )
        .bind(item_id)
        .fetch_all(&state.db)
        .await?;

        for (s_num,) in seasons {
            let s_url = format!(
                "{}/tv/{tmdb_id}/season/{s_num}",
                settings.tmdb_base_url.trim_end_matches('/')
            );
            let Ok(s_resp) = state
                .http
                .get(&s_url)
                .query(&[("api_key", api_key), ("language", "zh-CN")])
                .timeout(Duration::from_secs(15))
                .send()
                .await
            else {
                continue;
            };
            let Ok(s_json) = s_resp.json::<serde_json::Value>().await else {
                continue;
            };
            if let Some(s_poster) = s_json.get("poster_path").and_then(|v| v.as_str()) {
                let _ = sqlx::query(
                    "UPDATE media_items SET poster_source = COALESCE(poster_source, ?)
                     WHERE series_id = ? AND item_type = 'Season' AND season_number = ?",
                )
                .bind(format!("tmdb:{s_poster}"))
                .bind(item_id)
                .bind(s_num)
                .execute(&state.db)
                .await;
            }
            let mut ep_updated = 0usize;
            if let Some(eps) = s_json.get("episodes").and_then(|v| v.as_array()) {
                for ep in eps {
                    let Some(ep_num) = ep.get("episode_number").and_then(|v| v.as_i64()) else {
                        continue;
                    };
                    let ep_name = ep.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
                    let ep_overview = ep.get("overview").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
                    let ep_date = ep.get("air_date").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
                    let ep_still = ep
                        .get("still_path")
                        .and_then(|v| v.as_str())
                        .map(|p| format!("tmdb:{p}"));
                    if let Ok(r) = sqlx::query(
                        "UPDATE media_items SET
                            name = COALESCE(?, name), overview = COALESCE(?, overview),
                            premiere_date = COALESCE(?, premiere_date),
                            poster_source = COALESCE(?, poster_source),
                            scrape_status = 'done'
                         WHERE series_id = ? AND item_type = 'Episode'
                           AND season_number = ? AND episode_number = ? AND metadata_locked = 0",
                    )
                    .bind(ep_name)
                    .bind(ep_overview)
                    .bind(ep_date)
                    .bind(ep_still)
                    .bind(item_id)
                    .bind(s_num)
                    .bind(ep_num)
                    .execute(&state.db)
                    .await
                    {
                        ep_updated += r.rows_affected() as usize;
                    }
                }
            }
            if let Some(tid) = task_id {
                log_task(
                    state,
                    tid,
                    "info",
                    format!("已同步 TMDB #{tmdb_id} 第 {s_num} 季分集元数据 ({ep_updated} 集)"),
                )
                .await;
            }
        }
        // Automatically merge sibling Series in the same library that bound to the same TMDB ID
        if let Some(ref it) = item {
            let _ = merge_same_tmdb_series(state, &it.library_id, tmdb_id, task_id).await?;
        }
    }
    Ok(())
}

/// Merge all `Series` rows in `library_id` that share `tmdb_id` into one canonical `Series`.
/// Preserves each `Episode`'s physical `virtual_path` and merges matching `Season` containers.
pub async fn merge_same_tmdb_series(
    state: &Arc<AppState>,
    library_id: &str,
    tmdb_id: &str,
    task_id: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let tmdb_id = tmdb_id.trim();
    if tmdb_id.is_empty() {
        return Ok(None);
    }
    let series_list: Vec<MediaItemRow> = sqlx::query_as(
        "SELECT * FROM media_items
         WHERE library_id = ? AND item_type = 'Series' AND tmdb_id = ?
         ORDER BY
           COALESCE((SELECT MIN(COALESCE(e.season_number, 1)) FROM media_items e WHERE e.series_id = media_items.id AND e.item_type = 'Episode'), 9999) ASC,
           created_at ASC",
    )
    .bind(library_id)
    .bind(tmdb_id)
    .fetch_all(&state.db)
    .await?;

    if series_list.len() <= 1 {
        return Ok(series_list.first().map(|s| s.id.clone()));
    }

    let canonical = &series_list[0];
    let now = now_unix();

    // Track (season_number, episode_number) already present in canonical to prevent merging
    // duplicate versions / overlapping copies of the same season (e.g. 1080p vs 4K folders).
    let canonical_ep_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT DISTINCT COALESCE(season_number, 1), episode_number
         FROM media_items
         WHERE series_id = ? AND item_type = 'Episode' AND episode_number IS NOT NULL",
    )
    .bind(&canonical.id)
    .fetch_all(&state.db)
    .await?;
    let mut canonical_eps: std::collections::HashSet<(i64, i64)> =
        canonical_ep_rows.into_iter().collect();

    for dup in &series_list[1..] {
        let dup_ep_rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT DISTINCT COALESCE(season_number, 1), episode_number
             FROM media_items
             WHERE series_id = ? AND item_type = 'Episode' AND episode_number IS NOT NULL",
        )
        .bind(&dup.id)
        .fetch_all(&state.db)
        .await?;

        if let Some((sn, ep)) = dup_ep_rows.iter().find(|k| canonical_eps.contains(*k)) {
            let msg = format!(
                "跳过自动合并「{}」({})：与「{}」(TMDB #{tmdb_id}) 存在重叠集号 S{:02}E{:02}，保持独立卡片",
                dup.name, dup.virtual_path, canonical.name, sn, ep
            );
            tracing::warn!("{msg}");
            if let Some(tid) = task_id {
                log_task(state, tid, "warn", msg).await;
            } else {
                state.push_log("warn", "scrape", msg).await;
            }
            continue;
        }

        let season_nums: Vec<(i64,)> = sqlx::query_as(
            "SELECT DISTINCT COALESCE(season_number, 1) FROM media_items
             WHERE series_id = ? AND item_type = 'Episode'",
        )
        .bind(&dup.id)
        .fetch_all(&state.db)
        .await?;

        for (sn,) in season_nums {
            let target_season_id = stable_uuid("qtj", &format!("season:{}:{sn}", canonical.id));
            let s_name = if sn == 0 {
                "特别篇".to_string()
            } else {
                format!("第 {sn} 季")
            };
            let sort_name = format!("{sn:04}");
            let vpath = format!("/{}/Season {:02}", canonical.name, sn);

            let dup_poster: Option<(Option<String>,)> = sqlx::query_as(
                "SELECT poster_source FROM media_items
                 WHERE series_id = ? AND item_type = 'Season' AND season_number = ? LIMIT 1",
            )
            .bind(&dup.id)
            .bind(sn)
            .fetch_optional(&state.db)
            .await?;
            let dup_poster_src = dup_poster.and_then(|r| r.0);

            let target_gen = canonical.scan_generation.max(dup.scan_generation);
            sqlx::query(
                "INSERT INTO media_items (
                    id, library_id, parent_id, series_id, item_type, name, sort_name,
                    season_number, virtual_path, poster_source, scrape_status, scan_generation, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, 'Season', ?, ?, ?, ?, ?, 'done', ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET
                    poster_source = COALESCE(media_items.poster_source, excluded.poster_source),
                    scan_generation = MAX(media_items.scan_generation, excluded.scan_generation),
                    updated_at = excluded.updated_at",
            )
            .bind(&target_season_id)
            .bind(library_id)
            .bind(&canonical.id)
            .bind(&canonical.id)
            .bind(&s_name)
            .bind(&sort_name)
            .bind(sn)
            .bind(&vpath)
            .bind(dup_poster_src)
            .bind(target_gen)
            .bind(now)
            .bind(now)
            .execute(&state.db)
            .await?;

            sqlx::query(
                "UPDATE media_items
                 SET parent_id = ?, series_id = ?, season_id = ?, updated_at = ?
                 WHERE series_id = ? AND item_type = 'Episode' AND COALESCE(season_number, 1) = ?",
            )
            .bind(&target_season_id)
            .bind(&canonical.id)
            .bind(&target_season_id)
            .bind(now)
            .bind(&dup.id)
            .bind(sn)
            .execute(&state.db)
            .await?;
        }

        // Remove duplicate Season containers and the now-empty duplicate Series row
        sqlx::query("DELETE FROM media_items WHERE series_id = ? AND item_type = 'Season'")
            .bind(&dup.id)
            .execute(&state.db)
            .await?;
        sqlx::query("DELETE FROM media_items WHERE id = ?")
            .bind(&dup.id)
            .execute(&state.db)
            .await?;

        let _ = tokio::fs::remove_file(state.images_dir.join(format!("{}_primary.img", dup.id))).await;
        let _ = tokio::fs::remove_file(state.images_dir.join(format!("{}_backdrop.img", dup.id))).await;

        let msg = format!(
            "已将「{}」({}) 合并到主剧集「{}」(TMDB #{tmdb_id})",
            dup.name, dup.virtual_path, canonical.name
        );
        tracing::info!("{msg}");
        if let Some(tid) = task_id {
            log_task(state, tid, "info", msg).await;
        } else {
            state.push_log("info", "scrape", msg).await;
        }
        canonical_eps.extend(dup_ep_rows);
    }

    sqlx::query("UPDATE media_items SET updated_at = ? WHERE id = ?")
        .bind(now)
        .bind(&canonical.id)
        .execute(&state.db)
        .await?;

    Ok(Some(canonical.id.clone()))
}

async fn apply_nfo(state: &AppState, item: &MediaItemRow, xml: &str) -> anyhow::Result<()> {
    let title = extract_xml_tag(xml, "title");
    let orig = extract_xml_tag(xml, "originaltitle");
    let plot = extract_xml_tag(xml, "plot").or_else(|| extract_xml_tag(xml, "outline"));
    let year: Option<i64> = extract_xml_tag(xml, "year").and_then(|y| y.parse().ok());
    let tmdb = extract_xml_tag(xml, "tmdbid");
    let imdb = extract_xml_tag(xml, "imdbid");

    sqlx::query(
        "UPDATE media_items SET
            name = COALESCE(?, name), original_title = COALESCE(?, original_title),
            overview = COALESCE(?, overview), year = COALESCE(?, year),
            tmdb_id = COALESCE(?, tmdb_id), imdb_id = COALESCE(?, imdb_id),
            scrape_status = 'done', updated_at = ?
         WHERE id = ?",
    )
    .bind(title)
    .bind(orig)
    .bind(plot)
    .bind(year)
    .bind(tmdb)
    .bind(imdb)
    .bind(now_unix())
    .bind(&item.id)
    .execute(&state.db)
    .await?;
    Ok(())
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let val = xml[start..end].trim();
    if val.is_empty() {
        None
    } else {
        Some(
            val.replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\""),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_season_3_for_di_renjie() {
        let seasons = vec![
            TmdbSeasonInfo { season_number: 1, name: "第一季".into(), air_date: Some("2004-08-06".into()), episode_count: 27, poster_path: None, overview: None },
            TmdbSeasonInfo { season_number: 2, name: "第二季".into(), air_date: Some("2006-11-20".into()), episode_count: 40, poster_path: None, overview: None },
            TmdbSeasonInfo { season_number: 3, name: "第三季".into(), air_date: Some("2008-03-15".into()), episode_count: 48, poster_path: None, overview: None },
        ];
        let res = infer_target_season(
            "神探狄仁杰3.8.2.Detective.Dee.Ⅲ.EP01-48.2008.2160p.WEB-DL.AVC.AAC",
            Some(2008),
            48,
            &seasons,
        );
        assert_eq!(res.map(|(sn, _)| sn), Some(3));
    }
}
