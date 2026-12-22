use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use crate::db::models::{LibraryRow, MediaItemRow};
use crate::library::parser::{
    clean_title, detect_subtitle_language, parse_episode_filename, parse_season_dir,
};
use crate::quark::QuarkEntry;
use crate::state::AppState;
use crate::tasks::{fail_task, finish_task, log_task, start_task, update_progress};
use crate::util::{
    file_ext, file_stem, is_image_ext, is_subtitle_ext, is_video_ext, new_id, now_unix, stable_uuid,
};

#[derive(Debug, Clone)]
struct DirContext {
    fid: String,
    rel_path: String, // e.g. "" for root, "良陈美锦", "良陈美锦/Season 01"
    depth: usize,
    series_id: Option<String>,
    series_root_fid: Option<String>,
    series_title: Option<String>,
    season_number: Option<i64>,
    season_id: Option<String>,
}

/// Schedule a library or subtree sync immediately (non-blocking).
pub fn spawn_sync(
    state: Arc<AppState>,
    library_id: String,
    target_fid: Option<String>,
    target_path: Option<String>,
    trigger_source: String,
) {
    tokio::spawn(async move {
        if let Err(e) = run_sync(
            state.clone(),
            &library_id,
            target_fid.as_deref(),
            target_path.as_deref(),
            &trigger_source,
        )
        .await
        {
            tracing::error!(library_id = %library_id, "sync failed: {e:#}");
            state
                .push_log("error", "sync", format!("Library {library_id} sync failed: {e}"))
                .await;
        }
    });
}

/// Schedule a debounced webhook sync (coalesces bursts of auto-save callbacks).
pub async fn schedule_debounced_sync(
    state: Arc<AppState>,
    library_id: String,
    target_fid: Option<String>,
    target_path: Option<String>,
    trigger_source: String,
) {
    let settings = state.settings_snapshot().await;
    let wait_secs = settings.webhook_debounce_secs + settings.webhook_delay_secs;
    let key = format!(
        "{}:{}",
        library_id,
        target_fid.as_deref().unwrap_or("__ALL__")
    );
    let mut map = state.webhook_debouncers.lock().await;
    if let Some(old) = map.remove(&key) {
        old.abort();
    }
    // If this is a full library sync, cancel any pending subtree triggers for the same library
    if target_fid.is_none() {
        let prefix = format!("{library_id}:");
        let keys: Vec<String> = map
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in keys {
            if let Some(h) = map.remove(&k) {
                h.abort();
            }
        }
    }
    let state_clone = state.clone();
    let key_clone = key.clone();
    let handle = tokio::spawn(async move {
        if wait_secs > 0 {
            tokio::time::sleep(Duration::from_secs(wait_secs)).await;
        }
        state_clone.webhook_debouncers.lock().await.remove(&key_clone);
        spawn_sync(state_clone, library_id, target_fid, target_path, trigger_source);
    });
    map.insert(key, handle.abort_handle());
}

/// Execute a sync job synchronously (per-library mutex ensures no overlapping scans).
pub async fn run_sync(
    state: Arc<AppState>,
    library_id: &str,
    target_fid: Option<&str>,
    target_path: Option<&str>,
    trigger_source: &str,
) -> anyhow::Result<String> {
    let lock = state.get_library_lock(library_id).await;
    let _guard = lock.lock().await;

    let lib: LibraryRow = sqlx::query_as("SELECT * FROM libraries WHERE id = ?")
        .bind(library_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("library {library_id} not found"))?;

    let job_id = new_id();
    let now = now_unix();
    let task_title = match target_path.filter(|s| !s.is_empty()) {
        Some(p) => format!("同步「{}」({p})", lib.name),
        None => format!("同步媒体库「{}」", lib.name),
    };
    let bg_task_id = start_task(&state, "sync", task_title, trigger_source, 0).await;

    sqlx::query(
        "INSERT INTO sync_jobs (id, library_id, target_fid, target_path, trigger_source, status, created_at, started_at)
         VALUES (?, ?, ?, ?, ?, 'running', ?, ?)",
    )
    .bind(&job_id)
    .bind(library_id)
    .bind(target_fid)
    .bind(target_path)
    .bind(trigger_source)
    .bind(now)
    .bind(now)
    .execute(&state.db)
    .await?;

    let res = execute_scan(&state, &lib, &bg_task_id, target_fid, target_path).await;
    let finished = now_unix();
    match res {
        Ok((scanned_dirs, added, updated, deleted)) => {
            sqlx::query(
                "UPDATE sync_jobs SET status='done', scanned_dirs=?, added_count=?, updated_count=?, deleted_count=?, finished_at=? WHERE id=?",
            )
            .bind(scanned_dirs)
            .bind(added)
            .bind(updated)
            .bind(deleted)
            .bind(finished)
            .bind(&job_id)
            .execute(&state.db)
            .await?;

            sqlx::query("UPDATE libraries SET last_scanned_at=?, updated_at=? WHERE id=?")
                .bind(finished)
                .bind(finished)
                .bind(library_id)
                .execute(&state.db)
                .await?;

            let summary = format!("目录 {scanned_dirs}, 新增 {added}, 更新 {updated}, 删除 {deleted}");
            finish_task(&state, &bg_task_id, summary).await;
            if added > 0 || updated > 0 {
                state.scrape_notify.notify_one();
            }
            Ok(job_id)
        }
        Err(e) => {
            sqlx::query(
                "UPDATE sync_jobs SET status='failed', error_message=?, finished_at=? WHERE id=?",
            )
            .bind(e.to_string())
            .bind(finished)
            .bind(&job_id)
            .execute(&state.db)
            .await?;
            fail_task(&state, &bg_task_id, e.to_string()).await;
            Err(e)
        }
    }
}

async fn execute_scan(
    state: &Arc<AppState>,
    lib: &LibraryRow,
    bg_task_id: &str,
    target_fid: Option<&str>,
    target_path: Option<&str>,
) -> anyhow::Result<(i64, i64, i64, i64)> {
    let gen = lib.scan_generation + 1;
    sqlx::query("UPDATE libraries SET scan_generation = ? WHERE id = ?")
        .bind(gen)
        .bind(&lib.id)
        .execute(&state.db)
        .await?;

    let strip_lib_prefix = |p: &str| -> String {
        let trimmed_lib = lib.quark_path.trim_matches('/');
        let trimmed_p = p.trim_matches('/');
        if !trimmed_lib.is_empty()
            && trimmed_p.to_ascii_lowercase().starts_with(&trimmed_lib.to_ascii_lowercase())
        {
            trimmed_p[trimmed_lib.len()..].trim_start_matches('/').to_string()
        } else {
            trimmed_p.to_string()
        }
    };

    let (start_fid, start_rel_path) = if target_fid == Some(lib.quark_fid.as_str()) {
        (lib.quark_fid.clone(), String::new())
    } else if let Some(fid) = target_fid {
        let existing_path: Option<(String,)> = sqlx::query_as(
            "SELECT virtual_path FROM media_items WHERE library_id=? AND quark_fid=? LIMIT 1",
        )
        .bind(&lib.id)
        .bind(fid)
        .fetch_optional(&state.db)
        .await?;
        let rel = existing_path
            .map(|r| strip_lib_prefix(&r.0))
            .or_else(|| target_path.map(&strip_lib_prefix))
            .unwrap_or_default();
        (fid.to_string(), rel)
    } else if let Some(p) = target_path {
        let rel = strip_lib_prefix(p);
        if rel.is_empty() {
            (lib.quark_fid.clone(), String::new())
        } else {
            let entry = state.quark.resolve_path_fid(&lib.quark_fid, &rel).await?;
            match entry {
                Some(e) if e.dir => (e.fid, rel),
                Some(e) => (
                    if e.pdir_fid.is_empty() {
                        lib.quark_fid.clone()
                    } else {
                        e.pdir_fid
                    },
                    rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default(),
                ),
                None => {
                    tracing::warn!("target_path '{}' not found under library '{}', falling back to full scan", p, lib.name);
                    (lib.quark_fid.clone(), String::new())
                }
            }
        }
    } else {
        (lib.quark_fid.clone(), String::new())
    };
    let is_subtree = !start_rel_path.is_empty() || start_fid != lib.quark_fid;

    let depth = if start_rel_path.is_empty() {
        0
    } else {
        start_rel_path.split('/').count()
    };

    // If starting inside a subtree, try to recover Series context from DB
    let (init_series_id, init_series_fid, init_series_title, init_season_num, init_season_id) =
        if is_subtree && !start_rel_path.is_empty() {
            recover_context(state, lib, &start_fid, &start_rel_path).await?
        } else {
            (None, None, None, None, None)
        };

    let mut queue = VecDeque::new();
    queue.push_back(DirContext {
        fid: start_fid.clone(),
        rel_path: start_rel_path.clone(),
        depth,
        series_id: init_series_id,
        series_root_fid: init_series_fid,
        series_title: init_series_title,
        season_number: init_season_num,
        season_id: init_season_id,
    });

    let rate_ms = state.settings_snapshot().await.scan_rate_limit_ms;
    let mut scanned_dirs = 0i64;
    let mut added = 0i64;
    let mut updated = 0i64;

    while let Some(mut ctx) = queue.pop_front() {
        if state.tasks.is_cancelled(bg_task_id).await {
            anyhow::bail!("任务已被用户取消（跳过删除清理以保护现有数据）");
        }
        let label = if ctx.rel_path.is_empty() { "/" } else { &ctx.rel_path };
        let approx_total = scanned_dirs + 1 + queue.len() as i64;
        update_progress(state, bg_task_id, scanned_dirs, approx_total, format!("扫描目录：{label}")).await;
        if scanned_dirs > 0 && rate_ms > 0 {
            tokio::time::sleep(Duration::from_millis(rate_ms)).await;
        }
        let entries = state.quark.list_dir_all(&ctx.fid).await?;
        scanned_dirs += 1;
        log_task(state, bg_task_id, "info", format!("扫描 {label} ({} 项)", entries.len())).await;

        let mut dirs: Vec<QuarkEntry> = Vec::new();
        let mut videos: Vec<QuarkEntry> = Vec::new();
        let mut subtitles: Vec<QuarkEntry> = Vec::new();
        let mut images: HashMap<String, QuarkEntry> = HashMap::new();
        let mut nfos: HashMap<String, QuarkEntry> = HashMap::new();

        for e in entries {
            if e.dir {
                dirs.push(e);
            } else if let Some(ext) = file_ext(&e.file_name) {
                if is_video_ext(&ext) {
                    videos.push(e);
                } else if is_subtitle_ext(&ext) {
                    subtitles.push(e);
                } else if is_image_ext(&ext) {
                    images.insert(e.file_name.to_ascii_lowercase(), e);
                } else if ext == "nfo" {
                    nfos.insert(e.file_name.to_ascii_lowercase(), e);
                }
            }
        }

        let dir_poster = find_dir_image(&images, &["poster", "folder", "cover", "show"]);
        let dir_backdrop = find_dir_image(&images, &["fanart", "backdrop", "background"]);
        let tvshow_nfo = nfos.get("tvshow.nfo");

        // Lazy Series creation for TV libraries: skip pure container/category folders that have
        // neither direct video files nor standard season subdirectories (S1/Season 01/第1季/Specials).
        let has_season_subdir = dirs.iter().any(|d| parse_season_dir(&d.file_name).is_some());
        if lib.collection_type == "tvshows"
            && ctx.series_id.is_none()
            && !ctx.rel_path.is_empty()
            && (!videos.is_empty() || has_season_subdir)
        {
            let folder_name = ctx.rel_path.rsplit('/').next().unwrap_or(&ctx.rel_path);
            let (title, year, tmdb_id, imdb_id) = clean_title(folder_name);
            let dir_vpath = format!("/{}", ctx.rel_path);
            // If episodes under this folder were already merged into a canonical Series with a TMDB ID,
            // reuse that canonical Series instead of re-creating a duplicate folder-level Series.
            let merged_target: Option<(String, Option<String>, String)> = sqlx::query_as(
                "SELECT s.id, s.quark_fid, s.name
                 FROM media_items e
                 JOIN media_items s ON s.id = e.series_id
                 WHERE e.library_id = ?
                   AND e.item_type = 'Episode'
                   AND e.virtual_path LIKE ?
                   AND s.item_type = 'Series'
                   AND s.tmdb_id IS NOT NULL
                 LIMIT 1",
            )
            .bind(&lib.id)
            .bind(format!("{dir_vpath}/%"))
            .fetch_optional(&state.db)
            .await?;

            if let Some((sid, sfid, sname)) = merged_target {
                touch_generation(state, &sid, gen).await?;
                ctx.series_id = Some(sid);
                ctx.series_root_fid = sfid;
                ctx.series_title = Some(sname);
            } else {
                let sid = ensure_series(
                    state,
                    &lib.id,
                    Some(&ctx.fid),
                    &title,
                    year,
                    tmdb_id.as_deref(),
                    imdb_id.as_deref(),
                    &dir_vpath,
                    gen,
                )
                .await?;
                ctx.series_id = Some(sid);
                ctx.series_root_fid = Some(ctx.fid.clone());
                ctx.series_title = Some(title);
            }
        }

        // Update series-level poster/backdrop/nfo if we are at the series root
        if let Some(sid) = &ctx.series_id {
            if ctx.series_root_fid.as_deref() == Some(ctx.fid.as_str()) {
                attach_sidecar_to_item(state, sid, dir_poster, dir_backdrop, tvshow_nfo).await?;
                touch_generation(state, sid, gen).await?;
            }
        }

        // Process videos in this directory
        for v in &videos {
            let v_rel = join_rel(&ctx.rel_path, &v.file_name);
            let stem = file_stem(&v.file_name);
            let ext = file_ext(&v.file_name).unwrap_or_else(|| "mp4".to_string());
            let video_nfo = nfos
                .get(&format!("{}.nfo", stem.to_ascii_lowercase()))
                .or_else(|| {
                    if lib.collection_type == "movies" {
                        nfos.get("movie.nfo")
                    } else {
                        None
                    }
                });

            let is_tv = match lib.collection_type.as_str() {
                "tvshows" => true,
                "movies" => false,
                _ => ctx.series_id.is_some()
                    || parse_episode_filename(stem, ctx.season_number, false)
                        .episode
                        .is_some(),
            };

            let (item_id, was_added, was_updated) = if is_tv {
                let parsed = parse_episode_filename(stem, ctx.season_number, true);
                let (series_id, series_title) = if let Some(sid) = &ctx.series_id {
                    (
                        sid.clone(),
                        ctx.series_title.clone().unwrap_or_else(|| parsed.title.clone()),
                    )
                } else {
                    // Flat file at root: group by parsed title
                    let st = if parsed.title.is_empty() {
                        stem.to_string()
                    } else {
                        parsed.title.clone()
                    };
                    let sid = ensure_series(
                        state,
                        &lib.id,
                        None,
                        &st,
                        parsed.year,
                        parsed.tmdb_id.as_deref(),
                        parsed.imdb_id.as_deref(),
                        &format!("/{st}"),
                        gen,
                    )
                    .await?;
                    (sid, st)
                };

                let s_num = parsed.season.or(ctx.season_number).unwrap_or(1);
                let season_id = if let (Some(csid), Some(csn)) = (&ctx.season_id, ctx.season_number)
                {
                    if csn == s_num {
                        touch_generation(state, csid, gen).await?;
                        csid.clone()
                    } else {
                        ensure_season(state, &lib.id, &series_id, &series_title, s_num, gen).await?
                    }
                } else {
                    ensure_season(state, &lib.id, &series_id, &series_title, s_num, gen).await?
                };

                let ep_name = match parsed.episode {
                    Some(ep) => format!("第 {ep} 集"),
                    None => stem.to_string(),
                };
                let sort_name = format!(
                    "S{:02}E{:04} {}",
                    s_num,
                    parsed.episode.unwrap_or(9999),
                    stem
                );

                upsert_file_item(
                    state,
                    &lib.id,
                    "Episode",
                    &season_id,
                    Some(&series_id),
                    Some(&season_id),
                    v,
                    &ctx.fid,
                    &format!("/{v_rel}"),
                    &ext,
                    &ep_name,
                    &sort_name,
                    parsed.year,
                    Some(s_num),
                    parsed.episode,
                    parsed.episode_end,
                    parsed.tmdb_id.as_deref(),
                    parsed.imdb_id.as_deref(),
                    dir_poster,
                    dir_backdrop,
                    video_nfo,
                    gen,
                )
                .await?
            } else {
                let (title, year, tmdb_id, imdb_id) = clean_title(stem);
                upsert_file_item(
                    state,
                    &lib.id,
                    "Movie",
                    &lib.id,
                    None,
                    None,
                    v,
                    &ctx.fid,
                    &format!("/{v_rel}"),
                    &ext,
                    &title,
                    &title,
                    year,
                    None,
                    None,
                    None,
                    tmdb_id.as_deref(),
                    imdb_id.as_deref(),
                    dir_poster,
                    dir_backdrop,
                    video_nfo,
                    gen,
                )
                .await?
            };

            if was_added {
                added += 1;
            } else if was_updated {
                updated += 1;
            }

            // Match sidecar subtitles for this video
            if !subtitles.is_empty() && (was_added || was_updated) {
                sync_subtitles(state, &item_id, stem, &subtitles).await?;
            }
        }

        // Enqueue subdirectories
        for d in dirs {
            let d_rel = join_rel(&ctx.rel_path, &d.file_name);
            let mut next = DirContext {
                fid: d.fid.clone(),
                rel_path: d_rel.clone(),
                depth: ctx.depth + 1,
                series_id: ctx.series_id.clone(),
                series_root_fid: ctx.series_root_fid.clone(),
                series_title: ctx.series_title.clone(),
                season_number: ctx.season_number,
                season_id: ctx.season_id.clone(),
            };

            if lib.collection_type == "tvshows" || lib.collection_type == "mixed" {
                if let Some(sn) = parse_season_dir(&d.file_name) {
                    next.season_number = Some(sn);
                    if let Some(sid) = &next.series_id {
                        let st = next.series_title.clone().unwrap_or_default();
                        let season_id =
                            ensure_season(state, &lib.id, sid, &st, sn, gen).await?;
                        next.season_id = Some(season_id);
                    }
                }
            }

            queue.push_back(next);
        }
    }

    // Cleanup deleted items ONLY after traversal succeeded completely
    let deleted = if !is_subtree || start_rel_path.is_empty() {
        let r = sqlx::query(
            "DELETE FROM media_items WHERE library_id = ? AND item_type IN ('Movie', 'Episode') AND scan_generation < ?",
        )
        .bind(&lib.id)
        .bind(gen)
        .execute(&state.db)
        .await?;
        r.rows_affected() as i64
    } else {
        let prefix = format!("/{}/%", start_rel_path.trim_matches('/'));
        let r = sqlx::query(
            "DELETE FROM media_items WHERE library_id = ? AND item_type IN ('Movie', 'Episode') AND virtual_path LIKE ? AND scan_generation < ?",
        )
        .bind(&lib.id)
        .bind(&prefix)
        .bind(gen)
        .execute(&state.db)
        .await?;
        r.rows_affected() as i64
    };

    // Prune empty Season / Series containers
    sqlx::query(
        "DELETE FROM media_items WHERE library_id = ? AND item_type = 'Season'
         AND NOT EXISTS (SELECT 1 FROM media_items c WHERE c.season_id = media_items.id AND c.item_type = 'Episode')",
    )
    .bind(&lib.id)
    .execute(&state.db)
    .await?;

    sqlx::query(
        "DELETE FROM media_items WHERE library_id = ? AND item_type = 'Series'
         AND NOT EXISTS (SELECT 1 FROM media_items c WHERE c.series_id = media_items.id AND c.item_type = 'Episode')",
    )
    .bind(&lib.id)
    .execute(&state.db)
    .await?;

    // Prune orphaned media_probe_cache entries
    let _ = sqlx::query(
        "DELETE FROM media_probe_cache WHERE NOT EXISTS (SELECT 1 FROM media_items m WHERE m.id = media_probe_cache.item_id)",
    )
    .execute(&state.db)
    .await;

    Ok((scanned_dirs, added, updated, deleted))
}

async fn recover_context(
    state: &AppState,
    lib: &LibraryRow,
    start_fid: &str,
    start_rel_path: &str,
) -> anyhow::Result<(Option<String>, Option<String>, Option<String>, Option<i64>, Option<String>)> {
    if lib.collection_type != "tvshows" {
        return Ok((None, None, None, None, None));
    }
    let parts: Vec<&str> = start_rel_path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return Ok((None, None, None, None, None));
    }

    // 1. Direct match by quark_fid (starting right at an existing Series root)
    if let Some(s) = sqlx::query_as::<_, MediaItemRow>(
        "SELECT * FROM media_items WHERE library_id=? AND item_type='Series' AND quark_fid=? LIMIT 1",
    )
    .bind(&lib.id)
    .bind(start_fid)
    .fetch_optional(&state.db)
    .await?
    {
        return Ok((Some(s.id), s.quark_fid, Some(s.name), None, None));
    }

    // 2. Walk path prefixes from deepest to shallowest to support arbitrarily nested Series roots
    for len in (1..=parts.len()).rev() {
        let candidate_vpath = format!("/{}", parts[..len].join("/"));
        let existing: Option<MediaItemRow> = sqlx::query_as(
            "SELECT * FROM media_items WHERE library_id=? AND item_type='Series' AND virtual_path=? LIMIT 1",
        )
        .bind(&lib.id)
        .bind(&candidate_vpath)
        .fetch_optional(&state.db)
        .await?;

        if let Some(s) = existing {
            let mut s_num = None;
            for part in &parts[len..] {
                if let Some(n) = parse_season_dir(part) {
                    s_num = Some(n);
                }
            }
            return Ok((Some(s.id), s.quark_fid, Some(s.name), s_num, None));
        }
    }
    Ok((None, None, None, None, None))
}

async fn ensure_series(
    state: &AppState,
    library_id: &str,
    root_fid: Option<&str>,
    title: &str,
    year: Option<i64>,
    tmdb_id: Option<&str>,
    imdb_id: Option<&str>,
    virtual_path: &str,
    gen: i64,
) -> anyhow::Result<String> {
    let key = match root_fid {
        Some(f) => format!("series:{library_id}:{f}"),
        None => format!("series_title:{library_id}:{}", title.to_ascii_lowercase()),
    };
    let id = stable_uuid("qtj", &key);
    let now = now_unix();

    let existing: Option<(i64,)> =
        sqlx::query_as("SELECT metadata_locked FROM media_items WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.db)
            .await?;

    if existing.is_some() {
        sqlx::query("UPDATE media_items SET scan_generation = ?, virtual_path = ?, updated_at = ? WHERE id = ?")
            .bind(gen)
            .bind(virtual_path)
            .bind(now)
            .bind(&id)
            .execute(&state.db)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO media_items (
                id, library_id, parent_id, item_type, name, sort_name, year,
                quark_fid, virtual_path, tmdb_id, imdb_id, scrape_status,
                scan_generation, created_at, updated_at
             ) VALUES (?, ?, ?, 'Series', ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?)",
        )
        .bind(&id)
        .bind(library_id)
        .bind(library_id)
        .bind(title)
        .bind(title)
        .bind(year)
        .bind(root_fid)
        .bind(virtual_path)
        .bind(tmdb_id)
        .bind(imdb_id)
        .bind(gen)
        .bind(now)
        .bind(now)
        .execute(&state.db)
        .await?;
    }
    Ok(id)
}

async fn ensure_season(
    state: &AppState,
    library_id: &str,
    series_id: &str,
    series_title: &str,
    season_number: i64,
    gen: i64,
) -> anyhow::Result<String> {
    let id = stable_uuid("qtj", &format!("season:{series_id}:{season_number}"));
    let now = now_unix();
    let name = if season_number == 0 {
        "特别篇".to_string()
    } else {
        format!("第 {season_number} 季")
    };
    let sort_name = format!("{season_number:04}");
    let vpath = format!("/{series_title}/Season {season_number:02}");

    sqlx::query(
        "INSERT INTO media_items (
            id, library_id, parent_id, series_id, item_type, name, sort_name,
            season_number, virtual_path, scrape_status, scan_generation, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'Season', ?, ?, ?, ?, 'done', ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET scan_generation = excluded.scan_generation",
    )
    .bind(&id)
    .bind(library_id)
    .bind(series_id)
    .bind(series_id)
    .bind(&name)
    .bind(&sort_name)
    .bind(season_number)
    .bind(&vpath)
    .bind(gen)
    .bind(now)
    .bind(now)
    .execute(&state.db)
    .await?;

    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn upsert_file_item(
    state: &AppState,
    library_id: &str,
    item_type: &str,
    parent_id: &str,
    series_id: Option<&str>,
    season_id: Option<&str>,
    entry: &QuarkEntry,
    parent_fid: &str,
    virtual_path: &str,
    container: &str,
    name: &str,
    sort_name: &str,
    year: Option<i64>,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    episode_end_number: Option<i64>,
    tmdb_id: Option<&str>,
    imdb_id: Option<&str>,
    dir_poster: Option<&QuarkEntry>,
    dir_backdrop: Option<&QuarkEntry>,
    nfo: Option<&QuarkEntry>,
    gen: i64,
) -> anyhow::Result<(String, bool, bool)> {
    let id = stable_uuid("qtj", &format!("file:{library_id}:{}", entry.fid));
    let now = now_unix();
    let existing: Option<(
        i64,
        i64,
        String,
        i64,
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
    )> = sqlx::query_as(
        "SELECT quark_updated_at, file_size, virtual_path, metadata_locked, nfo_updated_at,
                parent_id, series_id, season_id, episode_number
         FROM media_items WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.db)
    .await?;

    let nfo_fid = nfo.map(|n| n.fid.as_str());
    let nfo_upd = nfo.map(|n| n.updated_at).unwrap_or(0);
    let poster_src = if item_type == "Movie" {
        dir_poster.map(|p| format!("quark:{}", p.fid))
    } else {
        None
    };
    let backdrop_src = if item_type == "Movie" {
        dir_backdrop.map(|p| format!("quark:{}", p.fid))
    } else {
        None
    };

    match existing {
        Some((old_upd, old_size, old_path, locked, old_nfo_upd, old_parent, old_series, old_season, old_ep)) => {
            let file_changed = old_upd != entry.updated_at
                || old_size != entry.size
                || old_path != virtual_path
                || (nfo_fid.is_some() && nfo_upd != old_nfo_upd);
            let parent_changed = old_parent != parent_id
                || old_series.as_deref() != series_id
                || old_season.as_deref() != season_id;
            let ep_filled = item_type == "Episode"
                && locked == 0
                && old_ep.is_none()
                && episode_number.is_some();

            if !file_changed && !parent_changed && !ep_filled {
                sqlx::query("UPDATE media_items SET scan_generation = ? WHERE id = ?")
                    .bind(gen)
                    .bind(&id)
                    .execute(&state.db)
                    .await?;
                return Ok((id, false, false));
            }
            if !file_changed && parent_changed && !ep_filled {
                // If an unchanged Episode is already inside the SAME Series and already has a Season
                // assigned (e.g. merged multi-season show where filenames lack Sxx), keep its Season!
                if item_type == "Episode" && old_series.as_deref() == series_id {
                    if let Some(ref existing_season) = old_season {
                        touch_generation(state, existing_season, gen).await?;
                        sqlx::query("UPDATE media_items SET scan_generation = ? WHERE id = ?")
                            .bind(gen)
                            .bind(&id)
                            .execute(&state.db)
                            .await?;
                        return Ok((id, false, false));
                    }
                }
                sqlx::query(
                    "UPDATE media_items SET parent_id=?, series_id=?, season_id=?, scan_generation=?, updated_at=? WHERE id=?",
                )
                .bind(parent_id)
                .bind(series_id)
                .bind(season_id)
                .bind(gen)
                .bind(now)
                .bind(&id)
                .execute(&state.db)
                .await?;
                return Ok((id, false, true));
            }
            if locked != 0 {
                sqlx::query(
                    "UPDATE media_items SET parent_id=?, series_id=?, season_id=?, file_size=?, duration_ms=?, quark_updated_at=?, virtual_path=?, container=?, scan_generation=?, updated_at=? WHERE id=?",
                )
                .bind(parent_id)
                .bind(series_id)
                .bind(season_id)
                .bind(entry.size)
                .bind(entry.duration)
                .bind(entry.updated_at)
                .bind(virtual_path)
                .bind(container)
                .bind(gen)
                .bind(now)
                .bind(&id)
                .execute(&state.db)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE media_items SET parent_id=?, series_id=?, season_id=?, name=?, sort_name=?, year=COALESCE(?, year),
                     season_number=?, episode_number=?, episode_end_number=?, virtual_path=?, container=?,
                     file_size=?, duration_ms=?, video_width=COALESCE(?, video_width), video_height=COALESCE(?, video_height),
                     quark_updated_at=?, nfo_fid=COALESCE(?, nfo_fid), nfo_updated_at=?,
                     poster_source=COALESCE(poster_source, ?), backdrop_source=COALESCE(backdrop_source, ?),
                     scrape_status='pending', scan_generation=?, updated_at=? WHERE id=?",
                )
                .bind(parent_id)
                .bind(series_id)
                .bind(season_id)
                .bind(name)
                .bind(sort_name)
                .bind(year)
                .bind(season_number)
                .bind(episode_number)
                .bind(episode_end_number)
                .bind(virtual_path)
                .bind(container)
                .bind(entry.size)
                .bind(entry.duration)
                .bind(entry.video_width)
                .bind(entry.video_height)
                .bind(entry.updated_at)
                .bind(nfo_fid)
                .bind(nfo_upd)
                .bind(poster_src)
                .bind(backdrop_src)
                .bind(gen)
                .bind(now)
                .bind(&id)
                .execute(&state.db)
                .await?;
            }
            // Invalidate cached ffprobe stream info because the underlying file changed
            let _ = sqlx::query("DELETE FROM media_probe_cache WHERE item_id = ?")
                .bind(&id)
                .execute(&state.db)
                .await;
            Ok((id, false, true))
        }
        None => {
            sqlx::query(
                "INSERT INTO media_items (
                    id, library_id, parent_id, series_id, season_id, item_type,
                    name, sort_name, year, season_number, episode_number, episode_end_number,
                    quark_fid, quark_parent_fid, virtual_path, container, file_size,
                    duration_ms, video_width, video_height, quark_updated_at,
                    tmdb_id, imdb_id, poster_source, backdrop_source, nfo_fid, nfo_updated_at,
                    scrape_status, scan_generation, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?)",
            )
            .bind(&id)
            .bind(library_id)
            .bind(parent_id)
            .bind(series_id)
            .bind(season_id)
            .bind(item_type)
            .bind(name)
            .bind(sort_name)
            .bind(year)
            .bind(season_number)
            .bind(episode_number)
            .bind(episode_end_number)
            .bind(&entry.fid)
            .bind(parent_fid)
            .bind(virtual_path)
            .bind(container)
            .bind(entry.size)
            .bind(entry.duration)
            .bind(entry.video_width)
            .bind(entry.video_height)
            .bind(entry.updated_at)
            .bind(tmdb_id)
            .bind(imdb_id)
            .bind(poster_src)
            .bind(backdrop_src)
            .bind(nfo_fid)
            .bind(nfo_upd)
            .bind(gen)
            .bind(now)
            .bind(now)
            .execute(&state.db)
            .await?;
            Ok((id, true, false))
        }
    }
}

async fn sync_subtitles(
    state: &AppState,
    item_id: &str,
    video_stem: &str,
    subtitles: &[QuarkEntry],
) -> anyhow::Result<()> {
    let stem_lower = video_stem.to_ascii_lowercase();
    let matched: Vec<&QuarkEntry> = subtitles
        .iter()
        .filter(|s| s.file_name.to_ascii_lowercase().starts_with(&stem_lower))
        .collect();
    if matched.is_empty() {
        return Ok(());
    }
    sqlx::query("DELETE FROM media_subtitles WHERE item_id = ? AND quark_fid NOT LIKE 'local:%'")
        .bind(item_id)
        .execute(&state.db)
        .await?;
    for (idx, sub) in matched.iter().enumerate() {
        let codec = file_ext(&sub.file_name).unwrap_or_else(|| "srt".to_string());
        let (lang, title) = detect_subtitle_language(&sub.file_name);
        sqlx::query(
            "INSERT INTO media_subtitles (id, item_id, stream_index, quark_fid, file_name, language, title, codec, is_default)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(new_id())
        .bind(item_id)
        .bind((idx as i64) + 10)
        .bind(&sub.fid)
        .bind(&sub.file_name)
        .bind(lang)
        .bind(title)
        .bind(codec)
        .bind(if idx == 0 { 1 } else { 0 })
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

async fn attach_sidecar_to_item(
    state: &AppState,
    item_id: &str,
    poster: Option<&QuarkEntry>,
    backdrop: Option<&QuarkEntry>,
    nfo: Option<&QuarkEntry>,
) -> anyhow::Result<()> {
    let p = poster.map(|e| format!("quark:{}", e.fid));
    let b = backdrop.map(|e| format!("quark:{}", e.fid));
    let n = nfo.map(|e| e.fid.as_str());
    let nu = nfo.map(|e| e.updated_at).unwrap_or(0);
    if p.is_some() || b.is_some() || n.is_some() {
        sqlx::query(
            "UPDATE media_items SET
                poster_source = COALESCE(poster_source, ?),
                backdrop_source = COALESCE(backdrop_source, ?),
                nfo_fid = COALESCE(?, nfo_fid),
                nfo_updated_at = CASE WHEN ? IS NOT NULL THEN ? ELSE nfo_updated_at END
             WHERE id = ?",
        )
        .bind(p)
        .bind(b)
        .bind(n)
        .bind(n)
        .bind(nu)
        .bind(item_id)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

async fn touch_generation(state: &AppState, item_id: &str, gen: i64) -> anyhow::Result<()> {
    sqlx::query("UPDATE media_items SET scan_generation = ? WHERE id = ?")
        .bind(gen)
        .bind(item_id)
        .execute(&state.db)
        .await?;
    Ok(())
}

fn find_dir_image<'a>(
    images: &'a HashMap<String, QuarkEntry>,
    stems: &[&str],
) -> Option<&'a QuarkEntry> {
    for s in stems {
        for ext in &["jpg", "jpeg", "png", "webp"] {
            if let Some(e) = images.get(&format!("{s}.{ext}")) {
                return Some(e);
            }
        }
    }
    None
}

fn join_rel(base: &str, child: &str) -> String {
    if base.is_empty() {
        child.to_string()
    } else {
        format!("{base}/{child}")
    }
}
