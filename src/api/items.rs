use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use sqlx::QueryBuilder;

use crate::api::auth::require_auth;
use crate::api::dto::{item_dto, library_view_dto};
use crate::db::models::{LibraryRow, MediaItemRow, MediaSubtitleRow, UserDataRow};
use crate::state::AppState;

fn q_get<'a>(q: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    q.get(key)
        .or_else(|| {
            q.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        })
        .map(|s| s.as_str())
}

fn q_bool(q: &HashMap<String, String>, key: &str) -> bool {
    q_get(q, key)
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
}

fn q_i64(q: &HashMap<String, String>, key: &str) -> Option<i64> {
    q_get(q, key).and_then(|v| v.parse::<i64>().ok())
}

pub async fn user_views(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(_user_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers, &query).await {
        return r;
    }
    views_impl(&state).await
}

pub async fn user_views_no_id(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers, &query).await {
        return r;
    }
    views_impl(&state).await
}

async fn views_impl(state: &AppState) -> Response {
    let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries ORDER BY created_at ASC")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    let sid = state.settings_snapshot().await.server_id;
    let mut items: Vec<Value> = Vec::with_capacity(libs.len());
    for l in &libs {
        let tag = crate::api::images::library_image_tag(state, &l.id).await;
        items.push(library_view_dto(l, &sid, tag.as_deref()));
    }
    let total = items.len();
    Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": 0
    }))
    .into_response()
}

fn merge_query_pairs(pairs: Vec<(String, String)>) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for (k, v) in pairs {
        if let Some(existing) = map.get_mut(&k) {
            if !existing.is_empty() && !v.is_empty() {
                existing.push(',');
                existing.push_str(&v);
            } else if existing.is_empty() {
                *existing = v;
            }
        } else {
            map.insert(k, v);
        }
    }
    map
}

pub async fn user_items(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(_user_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let query = merge_query_pairs(pairs);
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    query_items(&state, &auth.id, Some(&auth.token), &query).await
}

pub async fn items_no_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let query = merge_query_pairs(pairs);
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    query_items(&state, &auth.id, Some(&auth.token), &query).await
}

async fn query_items(
    state: &AppState,
    user_id: &str,
    token: Option<&str>,
    query: &HashMap<String, String>,
) -> Response {
    let parent_id_norm = q_get(query, "ParentId")
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('-', ""));
    let parent_id = parent_id_norm.as_deref();
    let recursive = q_bool(query, "Recursive");
    let include_types = q_get(query, "IncludeItemTypes").filter(|s| !s.is_empty());
    let search_term = q_get(query, "SearchTerm").filter(|s| !s.is_empty());
    let filters = q_get(query, "Filters").filter(|s| !s.is_empty());
    let ids_param = q_get(query, "Ids").filter(|s| !s.is_empty());
    let exclude_ids_param = q_get(query, "ExcludeItemIds").filter(|s| !s.is_empty());
    let name_starts_with = q_get(query, "NameStartsWith").filter(|s| !s.is_empty());
    let years_param = q_get(query, "Years").filter(|s| !s.is_empty());

    // Match Jellyfin: GET /Items?userId=... with no ParentId/Recursive/filter/Ids returns root library views
    if parent_id.is_none()
        && !recursive
        && include_types.is_none()
        && search_term.is_none()
        && filters.is_none()
        && ids_param.is_none()
        && name_starts_with.is_none()
        && years_param.is_none()
    {
        return views_impl(state).await;
    }
    let start_index = q_i64(query, "StartIndex").unwrap_or(0).max(0);
    let limit = q_i64(query, "Limit").unwrap_or(100).clamp(1, 500);
    let sort_by = q_get(query, "SortBy").unwrap_or("SortName");
    let sort_order = q_get(query, "SortOrder").unwrap_or("Ascending");

    // Check if parent_id is a library
    let parent_is_lib = if let Some(pid) = parent_id {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM libraries WHERE id = ?")
            .bind(pid)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0)
            > 0
    } else {
        false
    };

    let mut qb = QueryBuilder::new("SELECT m.* FROM media_items m LEFT JOIN user_data u ON u.item_id = m.id AND u.user_id = ");
    qb.push_bind(user_id);
    qb.push(" WHERE 1=1");

    let mut cqb = QueryBuilder::new("SELECT COUNT(*) FROM media_items m LEFT JOIN user_data u ON u.item_id = m.id AND u.user_id = ");
    cqb.push_bind(user_id);
    cqb.push(" WHERE 1=1");

    if let Some(pid) = parent_id {
        if recursive && parent_is_lib {
            qb.push(" AND m.library_id = ").push_bind(pid);
            cqb.push(" AND m.library_id = ").push_bind(pid);
        } else if recursive {
            qb.push(" AND (m.parent_id = ")
                .push_bind(pid)
                .push(" OR m.series_id = ")
                .push_bind(pid)
                .push(" OR m.season_id = ")
                .push_bind(pid)
                .push(")");
            cqb.push(" AND (m.parent_id = ")
                .push_bind(pid)
                .push(" OR m.series_id = ")
                .push_bind(pid)
                .push(" OR m.season_id = ")
                .push_bind(pid)
                .push(")");
        } else {
            qb.push(" AND m.parent_id = ").push_bind(pid);
            cqb.push(" AND m.parent_id = ").push_bind(pid);
        }
    }

    if let Some(ids_str) = ids_param {
        let ids: Vec<String> = ids_str
            .split(',')
            .map(|s| s.trim().replace('-', ""))
            .filter(|s| !s.is_empty())
            .collect();
        if !ids.is_empty() {
            qb.push(" AND m.id IN (");
            cqb.push(" AND m.id IN (");
            let mut sep = qb.separated(", ");
            let mut csep = cqb.separated(", ");
            for id in ids {
                sep.push_bind(id.clone());
                csep.push_bind(id);
            }
            sep.push_unseparated(")");
            csep.push_unseparated(")");
        }
    }

    if let Some(ex_str) = exclude_ids_param {
        let ids: Vec<String> = ex_str
            .split(',')
            .map(|s| s.trim().replace('-', ""))
            .filter(|s| !s.is_empty())
            .collect();
        if !ids.is_empty() {
            qb.push(" AND m.id NOT IN (");
            cqb.push(" AND m.id NOT IN (");
            let mut sep = qb.separated(", ");
            let mut csep = cqb.separated(", ");
            for id in ids {
                sep.push_bind(id.clone());
                csep.push_bind(id);
            }
            sep.push_unseparated(")");
            csep.push_unseparated(")");
        }
    }

    if let Some(prefix) = name_starts_with {
        let pat = format!("{prefix}%");
        qb.push(" AND m.name LIKE ").push_bind(pat.clone());
        cqb.push(" AND m.name LIKE ").push_bind(pat);
    }

    if let Some(years_str) = years_param {
        let years: Vec<i64> = years_str
            .split(',')
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect();
        if !years.is_empty() {
            qb.push(" AND m.year IN (");
            cqb.push(" AND m.year IN (");
            let mut sep = qb.separated(", ");
            let mut csep = cqb.separated(", ");
            for y in years {
                sep.push_bind(y);
                csep.push_bind(y);
            }
            sep.push_unseparated(")");
            csep.push_unseparated(")");
        }
    }

    if let Some(types_str) = include_types {
        let types: Vec<&str> = types_str.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        if !types.is_empty() {
            qb.push(" AND m.item_type IN (");
            cqb.push(" AND m.item_type IN (");
            let mut sep = qb.separated(", ");
            let mut csep = cqb.separated(", ");
            for t in types {
                sep.push_bind(t);
                csep.push_bind(t);
            }
            sep.push_unseparated(")");
            csep.push_unseparated(")");
        }
    } else if parent_id.is_none() && !recursive && ids_param.is_none() {
        qb.push(" AND m.item_type IN ('Movie', 'Series')");
        cqb.push(" AND m.item_type IN ('Movie', 'Series')");
    }

    if let Some(term) = search_term {
        let pat = format!("%{term}%");
        qb.push(" AND (m.name LIKE ")
            .push_bind(pat.clone())
            .push(" OR m.original_title LIKE ")
            .push_bind(pat.clone())
            .push(")");
        cqb.push(" AND (m.name LIKE ")
            .push_bind(pat.clone())
            .push(" OR m.original_title LIKE ")
            .push_bind(pat)
            .push(")");
    }

    if let Some(f) = filters {
        for part in f.split(',').map(|s| s.trim()) {
            match part {
                "IsFavorite" => {
                    qb.push(" AND COALESCE(u.is_favorite, 0) = 1");
                    cqb.push(" AND COALESCE(u.is_favorite, 0) = 1");
                }
                "IsPlayed" => {
                    qb.push(" AND COALESCE(u.played, 0) = 1");
                    cqb.push(" AND COALESCE(u.played, 0) = 1");
                }
                "IsUnplayed" => {
                    qb.push(" AND COALESCE(u.played, 0) = 0");
                    cqb.push(" AND COALESCE(u.played, 0) = 0");
                }
                "IsResumable" => {
                    qb.push(" AND COALESCE(u.playback_position_ticks, 0) > 0 AND COALESCE(u.played, 0) = 0");
                    cqb.push(" AND COALESCE(u.playback_position_ticks, 0) > 0 AND COALESCE(u.played, 0) = 0");
                }
                _ => {}
            }
        }
    }

    let dir = if sort_order.eq_ignore_ascii_case("Descending") {
        "DESC"
    } else {
        "ASC"
    };
    let primary_sort = sort_by.split(',').next().unwrap_or("SortName").trim();
    let order_col = match primary_sort {
        "DateCreated" => "m.created_at",
        "DateLastContentAdded" => "m.updated_at",
        "PremiereDate" | "ProductionYear" => "COALESCE(m.year, 0)",
        "DatePlayed" => "COALESCE(u.last_played_at, 0)",
        "PlayCount" => "COALESCE(u.play_count, 0)",
        "IndexNumber" => "COALESCE(m.season_number, 0), COALESCE(m.episode_number, 0)",
        "Name" => "m.name",
        "Random" => "RANDOM()",
        _ => "m.sort_name",
    };
    qb.push(format!(" ORDER BY {order_col} {dir} LIMIT "));
    qb.push_bind(limit);
    qb.push(" OFFSET ");
    qb.push_bind(start_index);

    let total: i64 = cqb.build_query_scalar().fetch_one(&state.db).await.unwrap_or(0);
    let rows: Vec<MediaItemRow> = qb.build_query_as().fetch_all(&state.db).await.unwrap_or_default();

    let dtos = hydrate_items(state, user_id, token, &rows).await;
    Json(json!({
        "Items": dtos,
        "TotalRecordCount": total,
        "StartIndex": start_index
    }))
    .into_response()
}

pub async fn items_suggestions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let query = merge_query_pairs(pairs);
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let limit = q_i64(&query, "limit").unwrap_or(12).clamp(1, 50);
    let types_param = q_get(&query, "type").filter(|s| !s.is_empty());
    let rows: Vec<MediaItemRow> = if let Some(tstr) = types_param {
        let allowed: Vec<&str> = tstr
            .split(',')
            .map(str::trim)
            .filter(|s| matches!(*s, "Movie" | "Series" | "Episode"))
            .collect();
        if allowed.is_empty() {
            sqlx::query_as(
                "SELECT * FROM media_items WHERE item_type IN ('Movie', 'Series')
                 ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(limit)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default()
        } else {
            let mut qb = QueryBuilder::new("SELECT * FROM media_items WHERE item_type IN (");
            let mut sep = qb.separated(", ");
            for t in allowed {
                sep.push_bind(t);
            }
            sep.push_unseparated(") ORDER BY updated_at DESC LIMIT ");
            qb.push_bind(limit);
            qb.build_query_as()
                .fetch_all(&state.db)
                .await
                .unwrap_or_default()
        }
    } else {
        sqlx::query_as(
            "SELECT * FROM media_items WHERE item_type IN ('Movie', 'Series')
             ORDER BY updated_at DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    };
    let total = rows.len();
    let dtos = hydrate_items(&state, &auth.id, Some(&auth.token), &rows).await;
    Json(json!({ "Items": dtos, "TotalRecordCount": total, "StartIndex": 0 })).into_response()
}

pub async fn items_suggestions_for_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(_user_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    items_suggestions(State(state), headers, Query(pairs)).await
}

pub async fn latest_items(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(_user_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let query = merge_query_pairs(pairs);
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    latest_impl(&state, &auth.id, Some(&auth.token), &query).await
}

pub async fn latest_items_no_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let query = merge_query_pairs(pairs);
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    latest_impl(&state, &auth.id, Some(&auth.token), &query).await
}

async fn latest_impl(
    state: &AppState,
    user_id: &str,
    token: Option<&str>,
    query: &HashMap<String, String>,
) -> Response {
    let parent_id_norm = q_get(query, "ParentId")
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('-', ""));
    let parent_id = parent_id_norm.as_deref();
    let limit = q_i64(query, "Limit").unwrap_or(16).clamp(1, 100);
    let include_types = q_get(query, "IncludeItemTypes").filter(|s| !s.is_empty());
    let is_played_param = q_get(query, "IsPlayed").map(|v| v.to_ascii_lowercase());

    let mut qb = QueryBuilder::new(
        "SELECT m.* FROM media_items m LEFT JOIN user_data u ON u.item_id = m.id AND u.user_id = ",
    );
    qb.push_bind(user_id);
    qb.push(" WHERE 1=1");

    if let Some(pid) = parent_id {
        qb.push(" AND m.library_id = ").push_bind(pid);
    }

    if let Some(types_str) = include_types {
        let types: Vec<&str> = types_str
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !types.is_empty() {
            qb.push(" AND m.item_type IN (");
            let mut sep = qb.separated(", ");
            for t in types {
                sep.push_bind(t);
            }
            sep.push_unseparated(")");
        }
    } else {
        qb.push(" AND m.item_type IN ('Movie', 'Series')");
    }

    if matches!(is_played_param.as_deref(), Some("false" | "0")) {
        qb.push(" AND COALESCE(u.played, 0) = 0");
    } else if matches!(is_played_param.as_deref(), Some("true" | "1")) {
        qb.push(" AND COALESCE(u.played, 0) = 1");
    }

    qb.push(" ORDER BY m.updated_at DESC LIMIT ").push_bind(limit);
    let rows: Vec<MediaItemRow> = qb.build_query_as().fetch_all(&state.db).await.unwrap_or_default();

    let dtos = hydrate_items(state, user_id, token, &rows).await;
    Json(Value::Array(dtos)).into_response()
}

pub async fn resume_items(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(_user_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let query = merge_query_pairs(pairs);
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    resume_impl(&state, &auth.id, Some(&auth.token), &query).await
}

pub async fn resume_items_no_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let query = merge_query_pairs(pairs);
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    resume_impl(&state, &auth.id, Some(&auth.token), &query).await
}

async fn resume_impl(
    state: &AppState,
    user_id: &str,
    token: Option<&str>,
    query: &HashMap<String, String>,
) -> Response {
    let start_index = q_i64(query, "StartIndex").unwrap_or(0).max(0);
    let limit = q_i64(query, "Limit").unwrap_or(12).clamp(1, 100);
    let parent_id_norm = q_get(query, "ParentId")
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('-', ""));
    let parent_id = parent_id_norm.as_deref();

    let mut qb = QueryBuilder::new(
        "SELECT m.* FROM media_items m
         JOIN user_data u ON u.item_id = m.id AND u.user_id = ",
    );
    qb.push_bind(user_id);
    qb.push(" WHERE u.playback_position_ticks > 0 AND u.played = 0");

    let mut cqb = QueryBuilder::new(
        "SELECT COUNT(*) FROM media_items m
         JOIN user_data u ON u.item_id = m.id AND u.user_id = ",
    );
    cqb.push_bind(user_id);
    cqb.push(" WHERE u.playback_position_ticks > 0 AND u.played = 0");

    if let Some(pid) = parent_id {
        qb.push(" AND m.library_id = ").push_bind(pid);
        cqb.push(" AND m.library_id = ").push_bind(pid);
    }

    qb.push(" ORDER BY COALESCE(u.last_played_at, 0) DESC LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(start_index);

    let total: i64 = cqb.build_query_scalar().fetch_one(&state.db).await.unwrap_or(0);
    let rows: Vec<MediaItemRow> = qb.build_query_as().fetch_all(&state.db).await.unwrap_or_default();

    let dtos = hydrate_items(state, user_id, token, &rows).await;
    Json(json!({ "Items": dtos, "TotalRecordCount": total, "StartIndex": start_index })).into_response()
}

pub async fn get_item_for_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((_user_id, item_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    get_item_impl(&state, &auth.id, Some(&auth.token), &item_id).await
}

pub async fn get_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    get_item_impl(&state, &auth.id, Some(&auth.token), &item_id).await
}

async fn get_item_impl(
    state: &AppState,
    user_id: &str,
    token: Option<&str>,
    item_id: &str,
) -> Response {
    let item_id_norm = item_id.replace('-', "");
    let item: Option<MediaItemRow> = sqlx::query_as("SELECT * FROM media_items WHERE id = ?")
        .bind(&item_id_norm)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);

    let Some(item) = item else {
        // Also check libraries table (some clients query /Items/{libraryId})
        let lib: Option<LibraryRow> = sqlx::query_as("SELECT * FROM libraries WHERE id = ?")
            .bind(&item_id_norm)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
        if let Some(l) = lib {
            let sid = state.settings_snapshot().await.server_id;
            let tag = crate::api::images::library_image_tag(state, &l.id).await;
            return Json(library_view_dto(&l, &sid, tag.as_deref())).into_response();
        }
        return StatusCode::NOT_FOUND.into_response();
    };

    let subs: Vec<MediaSubtitleRow> =
        sqlx::query_as("SELECT * FROM media_subtitles WHERE item_id = ? ORDER BY stream_index ASC")
            .bind(&item.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();

    let mut dtos = hydrate_items_with_subs(state, user_id, token, std::slice::from_ref(&item), Some(&subs)).await;
    match dtos.pop() {
        Some(mut v) => {
            if !matches!(item.item_type.as_str(), "Folder" | "Series" | "Season") {
                if let Some((probed, _)) =
                    crate::streaming::probe::load_cached_probe(&state.db, &item.id).await
                {
                    let ms = crate::api::dto::media_source_dto_with_probe(
                        &item,
                        &subs,
                        token,
                        Some(&probed),
                    );
                    if let Some(obj) = v.as_object_mut() {
                        if let Some(mstreams) = ms.get("MediaStreams") {
                            obj.insert("MediaStreams".into(), mstreams.clone());
                        }
                        obj.insert("MediaSources".into(), json!([ms]));
                    }
                }
            }
            Json(v).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn show_seasons(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(series_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let series_id_norm = series_id.replace('-', "");
    let rows: Vec<MediaItemRow> = sqlx::query_as(
        "SELECT * FROM media_items WHERE series_id = ? AND item_type = 'Season'
         ORDER BY COALESCE(season_number, 0) ASC",
    )
    .bind(&series_id_norm)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    let total = rows.len();
    let dtos = hydrate_items(&state, &auth.id, Some(&auth.token), &rows).await;
    Json(json!({ "Items": dtos, "TotalRecordCount": total, "StartIndex": 0 })).into_response()
}

pub async fn show_episodes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(series_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let series_id = series_id.replace('-', "");
    let season_id_norm = q_get(&query, "SeasonId")
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('-', ""));
    let season_id = season_id_norm.as_deref();
    let season_num = q_i64(&query, "Season");
    let rows: Vec<MediaItemRow> = if let Some(sid) = season_id {
        sqlx::query_as(
            "SELECT * FROM media_items WHERE series_id = ? AND season_id = ? AND item_type = 'Episode'
             ORDER BY COALESCE(episode_number, 9999) ASC, sort_name ASC",
        )
        .bind(&series_id)
        .bind(sid)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    } else if let Some(sn) = season_num {
        sqlx::query_as(
            "SELECT * FROM media_items WHERE series_id = ? AND season_number = ? AND item_type = 'Episode'
             ORDER BY COALESCE(episode_number, 9999) ASC, sort_name ASC",
        )
        .bind(&series_id)
        .bind(sn)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    } else {
        sqlx::query_as(
            "SELECT * FROM media_items WHERE series_id = ? AND item_type = 'Episode'
             ORDER BY COALESCE(season_number, 0) ASC, COALESCE(episode_number, 9999) ASC, sort_name ASC",
        )
        .bind(&series_id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    };
    let total = rows.len();
    let dtos = hydrate_items(&state, &auth.id, Some(&auth.token), &rows).await;
    Json(json!({ "Items": dtos, "TotalRecordCount": total, "StartIndex": 0 })).into_response()
}

pub async fn next_up(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let limit = q_i64(&query, "Limit").unwrap_or(12).clamp(1, 50);
    let series_id_norm = q_get(&query, "SeriesId")
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('-', ""));
    let series_id = series_id_norm.as_deref();

    let rows: Vec<MediaItemRow> = if let Some(sid) = series_id {
        sqlx::query_as(
            "SELECT m.* FROM media_items m
             LEFT JOIN user_data u ON u.item_id = m.id AND u.user_id = ?
             WHERE m.series_id = ? AND m.item_type = 'Episode' AND COALESCE(u.played, 0) = 0
             ORDER BY COALESCE(m.season_number, 1) ASC, COALESCE(m.episode_number, 9999) ASC LIMIT ?",
        )
        .bind(&auth.id)
        .bind(sid)
        .bind(limit)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    } else {
        // First unplayed episode for recently played series
        sqlx::query_as(
            "SELECT m.* FROM media_items m
             LEFT JOIN user_data u ON u.item_id = m.id AND u.user_id = ?
             WHERE m.item_type = 'Episode' AND COALESCE(u.played, 0) = 0
               AND m.series_id IN (
                   SELECT DISTINCT m2.series_id FROM user_data u2
                   JOIN media_items m2 ON m2.id = u2.item_id
                   WHERE u2.user_id = ? AND m2.series_id IS NOT NULL
               )
             GROUP BY m.series_id
             HAVING MIN(COALESCE(m.season_number, 1) * 10000 + COALESCE(m.episode_number, 9999))
             LIMIT ?",
        )
        .bind(&auth.id)
        .bind(&auth.id)
        .bind(limit)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
    };

    let total = rows.len();
    let dtos = hydrate_items(&state, &auth.id, Some(&auth.token), &rows).await;
    Json(json!({ "Items": dtos, "TotalRecordCount": total, "StartIndex": 0 })).into_response()
}

pub async fn search_hints(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers, &query).await {
        return r;
    }
    let term = q_get(&query, "SearchTerm").or_else(|| q_get(&query, "searchTerm")).unwrap_or("");
    let limit = q_i64(&query, "Limit").unwrap_or(20).clamp(1, 100);
    if term.trim().is_empty() {
        return Json(json!({ "SearchHints": [], "TotalRecordCount": 0 })).into_response();
    }
    let pat = format!("%{}%", term.trim());
    let rows: Vec<MediaItemRow> = sqlx::query_as(
        "SELECT * FROM media_items WHERE item_type IN ('Movie', 'Series', 'Episode')
         AND (name LIKE ? OR original_title LIKE ?) ORDER BY sort_name ASC LIMIT ?",
    )
    .bind(&pat)
    .bind(&pat)
    .bind(limit)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let hints: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "ItemId": r.id,
                "Id": r.id,
                "Name": r.name,
                "Type": r.item_type,
                "ProductionYear": r.year,
                "MediaType": if r.item_type == "Series" { "Unknown" } else { "Video" },
                "Artists": []
            })
        })
        .collect();
    let total = hints.len();
    Json(json!({ "SearchHints": hints, "TotalRecordCount": total })).into_response()
}

pub async fn item_counts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers, &query).await {
        return r;
    }
    let movie_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_items WHERE item_type='Movie'")
        .fetch_one(&state.db).await.unwrap_or(0);
    let series_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_items WHERE item_type='Series'")
        .fetch_one(&state.db).await.unwrap_or(0);
    let ep_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_items WHERE item_type='Episode'")
        .fetch_one(&state.db).await.unwrap_or(0);
    let item_count = movie_count + series_count + ep_count;
    Json(json!({
        "MovieCount": movie_count,
        "SeriesCount": series_count,
        "EpisodeCount": ep_count,
        "ArtistCount": 0,
        "ProgramCount": 0,
        "TrailerCount": 0,
        "SongCount": 0,
        "AlbumCount": 0,
        "MusicVideoCount": 0,
        "BoxSetCount": 0,
        "BookCount": 0,
        "ItemCount": item_count
    }))
    .into_response()
}

pub async fn root_folder(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers, &query).await {
        return r;
    }
    let sid = state.settings_snapshot().await.server_id;
    Json(json!({
        "Id": sid,
        "Name": "Media Folders",
        "ServerId": sid,
        "Type": "AggregateFolder",
        "IsFolder": true,
        "LocationType": "FileSystem",
        "ImageTags": {},
        "BackdropImageTags": []
    }))
    .into_response()
}

pub async fn empty_query_result() -> Json<Value> {
    Json(json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": 0 }))
}

pub async fn empty_theme_media(Path(item_id): Path<String>) -> Json<Value> {
    let owner_id = item_id.replace('-', "");
    Json(json!({
        "ThemeVideosResult": { "Items": [], "TotalRecordCount": 0, "StartIndex": 0, "OwnerId": owner_id },
        "ThemeSongsResult": { "Items": [], "TotalRecordCount": 0, "StartIndex": 0, "OwnerId": owner_id },
        "SoundtrackSongsResult": { "Items": [], "TotalRecordCount": 0, "StartIndex": 0, "OwnerId": owner_id }
    }))
}

pub async fn empty_theme_media_single(Path(item_id): Path<String>) -> Json<Value> {
    let owner_id = item_id.replace('-', "");
    Json(json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": 0, "OwnerId": owner_id }))
}

pub async fn empty_filters() -> Json<Value> {
    Json(json!({ "Genres": [], "Tags": [], "OfficialRatings": [], "Years": [] }))
}

pub async fn empty_filters2() -> Json<Value> {
    Json(json!({ "Genres": [], "Tags": [], "AudioLanguages": [], "SubtitleLanguages": [] }))
}

async fn hydrate_items(
    state: &AppState,
    user_id: &str,
    token: Option<&str>,
    rows: &[MediaItemRow],
) -> Vec<Value> {
    hydrate_items_with_subs(state, user_id, token, rows, None).await
}

async fn hydrate_items_with_subs(
    state: &AppState,
    user_id: &str,
    token: Option<&str>,
    rows: &[MediaItemRow],
    single_subs: Option<&[MediaSubtitleRow]>,
) -> Vec<Value> {
    let sid = state.settings_snapshot().await.server_id;
    type ParentMeta = (String, Option<String>, Option<String>);
    let mut series_meta: HashMap<String, Option<ParentMeta>> = HashMap::new();
    let mut season_meta: HashMap<String, Option<ParentMeta>> = HashMap::new();
    let mut out = Vec::with_capacity(rows.len());

    for r in rows {
        let ud: Option<UserDataRow> =
            sqlx::query_as("SELECT * FROM user_data WHERE user_id = ? AND item_id = ?")
                .bind(user_id)
                .bind(&r.id)
                .fetch_optional(&state.db)
                .await
                .unwrap_or(None);

        let smeta: Option<ParentMeta> = if let Some(ref s_id) = r.series_id {
            if let Some(cached) = series_meta.get(s_id) {
                cached.clone()
            } else {
                let row: Option<(String, Option<String>, Option<String>, i64)> = sqlx::query_as(
                    "SELECT name, poster_source, backdrop_source, updated_at FROM media_items WHERE id = ?",
                )
                .bind(s_id)
                .fetch_optional(&state.db)
                .await
                .unwrap_or(None);
                let val = row.map(|(n, ps, bs, ts)| {
                    (
                        n,
                        ps.map(|_| format!("p-{ts}")),
                        bs.map(|_| format!("b-{ts}")),
                    )
                });
                series_meta.insert(s_id.clone(), val.clone());
                val
            }
        } else {
            None
        };
        let sname = smeta.as_ref().map(|m| m.0.as_str());

        let semeta: Option<ParentMeta> = if let Some(ref se_id) = r.season_id {
            if let Some(cached) = season_meta.get(se_id) {
                cached.clone()
            } else {
                let row: Option<(String, Option<String>, Option<String>, i64)> = sqlx::query_as(
                    "SELECT name, poster_source, backdrop_source, updated_at FROM media_items WHERE id = ?",
                )
                .bind(se_id)
                .fetch_optional(&state.db)
                .await
                .unwrap_or(None);
                let val = row.map(|(n, ps, bs, ts)| {
                    (
                        n,
                        ps.map(|_| format!("p-{ts}")),
                        bs.map(|_| format!("b-{ts}")),
                    )
                });
                season_meta.insert(se_id.clone(), val.clone());
                val
            }
        } else {
            None
        };
        let sename = semeta.as_ref().map(|m| m.0.as_str());

        let (child_count, unplayed_count) = if r.item_type == "Series" {
            let cc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM media_items WHERE series_id = ? AND item_type = 'Episode'",
            )
            .bind(&r.id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);
            let uc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM media_items m LEFT JOIN user_data u ON u.item_id = m.id AND u.user_id = ?
                 WHERE m.series_id = ? AND m.item_type = 'Episode' AND COALESCE(u.played, 0) = 0",
            )
            .bind(user_id)
            .bind(&r.id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);
            (Some(cc), Some(uc))
        } else if r.item_type == "Season" {
            let cc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM media_items WHERE season_id = ? AND item_type = 'Episode'",
            )
            .bind(&r.id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);
            let uc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM media_items m LEFT JOIN user_data u ON u.item_id = m.id AND u.user_id = ?
                 WHERE m.season_id = ? AND m.item_type = 'Episode' AND COALESCE(u.played, 0) = 0",
            )
            .bind(user_id)
            .bind(&r.id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);
            (Some(cc), Some(uc))
        } else {
            (None, None)
        };

        let subs_slice = if rows.len() == 1 { single_subs } else { None };
        let mut dto = item_dto(
            r,
            &sid,
            ud.as_ref(),
            sname,
            sename,
            subs_slice,
            token,
            child_count,
            unplayed_count,
        );
        // Image tag inheritance matching serve_image():
        // - Primary:  Episode -> Season -> Series; Season -> Series
        // - Backdrop: Episode/Season -> Series
        if matches!(r.item_type.as_str(), "Season" | "Episode") {
            if let Some(obj) = dto.as_object_mut() {
                let series_p = smeta.as_ref().and_then(|m| m.1.clone());
                let series_b = smeta.as_ref().and_then(|m| m.2.clone());
                let season_p = semeta.as_ref().and_then(|m| m.1.clone());
                if let Some(ref sp) = series_p {
                    obj.insert("SeriesPrimaryImageTag".into(), json!(sp));
                }
                if r.poster_source.is_none() {
                    let inherited_p = if r.item_type == "Episode" {
                        season_p.or(series_p)
                    } else {
                        series_p
                    };
                    if let Some(tag) = inherited_p {
                        if let Some(it) = obj.get_mut("ImageTags").and_then(Value::as_object_mut) {
                            it.insert("Primary".into(), json!(tag));
                        }
                    }
                }
                if r.backdrop_source.is_none() {
                    if let Some(btag) = series_b {
                        obj.insert("BackdropImageTags".into(), json!([btag]));
                    }
                }
            }
        }
        out.push(dto);
    }
    out
}
