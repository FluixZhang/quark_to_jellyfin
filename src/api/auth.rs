use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::models::UserRow;
use crate::state::AppState;
use crate::util::{new_id, now_unix, unix_to_rfc3339, verify_password};

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: String,
    #[allow(dead_code)]
    pub username: String,
    pub is_admin: bool,
    pub token: String,
}

pub fn extract_token(headers: &HeaderMap, query: &HashMap<String, String>) -> Option<String> {
    for hdr in ["x-emby-token", "x-mediabrowser-token", "x-api-key"] {
        if let Some(v) = headers.get(hdr).and_then(|v| v.to_str().ok()) {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    for hdr in ["x-emby-authorization", "x-mediabrowser-authorization", "authorization"] {
        if let Some(auth) = headers.get(hdr).and_then(|v| v.to_str().ok()) {
            if let Some(t) = parse_mediabrowser_token(auth) {
                return Some(t);
            }
            if let Some(rest) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) {
                let t = rest.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
    }
    for (k, v) in query {
        if k.eq_ignore_ascii_case("api_key")
            || k.eq_ignore_ascii_case("apikey")
            || k.eq_ignore_ascii_case("x-emby-token")
            || k.eq_ignore_ascii_case("x-mediabrowser-token")
        {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn parse_mediabrowser_token(header_val: &str) -> Option<String> {
    // e.g. MediaBrowser Client="Tsukimi", Device="Linux", DeviceId="...", Version="...", Token="..."
    for part in header_val.split(',') {
        let trimmed = part.trim();
        let trimmed = trimmed
            .strip_prefix("MediaBrowser ")
            .or_else(|| trimmed.strip_prefix("Emby "))
            .unwrap_or(trimmed)
            .trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("Token") {
                let val = v.trim().trim_matches('"').trim_matches('\'').trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn parse_client_meta(header_val: &str) -> (String, String, String) {
    let mut app = String::new();
    let mut device = String::new();
    let mut device_id = String::new();
    for part in header_val.split(',') {
        let trimmed = part
            .trim()
            .strip_prefix("MediaBrowser ")
            .or_else(|| part.trim().strip_prefix("Emby "))
            .unwrap_or(part.trim())
            .trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            match k.trim().to_ascii_lowercase().as_str() {
                "client" => app = val,
                "device" => device = val,
                "deviceid" => device_id = val,
                _ => {}
            }
        }
    }
    (app, device, device_id)
}

pub async fn resolve_auth(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Option<AuthUser> {
    let token = extract_token(headers, query)?;

    // Check access_tokens
    let row: Option<(String, String, i64)> = sqlx::query_as(
        "SELECT u.id, u.username, u.is_admin
         FROM access_tokens t JOIN users u ON u.id = t.user_id
         WHERE t.token = ?",
    )
    .bind(&token)
    .fetch_optional(&state.db)
    .await
    .ok()?;

    if let Some((id, username, is_admin)) = row {
        return Some(AuthUser {
            id,
            username,
            is_admin: is_admin != 0,
            token,
        });
    }

    None
}

pub async fn require_auth(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<AuthUser, Response> {
    resolve_auth(state, headers, query)
        .await
        .ok_or_else(|| (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Unauthorized" }))).into_response())
}

pub async fn require_admin(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<AuthUser, Response> {
    let user = require_auth(state, headers, query).await?;
    if !user.is_admin {
        return Err((StatusCode::FORBIDDEN, Json(json!({ "error": "Admin required" }))).into_response());
    }
    Ok(user)
}

pub fn user_dto(user: &UserRow, server_id: &str, allow_transcode: bool) -> Value {
    let configuration = json!({
        "AudioLanguagePreference": "",
        "PlayDefaultAudioTrack": true,
        "SubtitleLanguagePreference": "",
        "DisplayMissingEpisodes": false,
        "GroupedFolders": [],
        "SubtitleMode": "Default",
        "DisplayCollectionsView": false,
        "EnableLocalPassword": false,
        "OrderedViews": [],
        "LatestItemsExcludes": [],
        "MyMediaExcludes": [],
        "HidePlayedInLatest": false,
        "RememberAudioSelections": true,
        "RememberSubtitleSelections": true,
        "EnableNextEpisodeAutoPlay": true,
        "CastReceiverId": ""
    });
    let mut p = serde_json::Map::new();
    p.insert("IsAdministrator".into(), json!(user.is_admin != 0));
    p.insert("IsHidden".into(), json!(false));
    p.insert("IsDisabled".into(), json!(false));
    p.insert("BlockedTags".into(), json!([]));
    p.insert("AllowedTags".into(), json!([]));
    p.insert("EnableUserPreferenceAccess".into(), json!(true));
    p.insert("AccessSchedules".into(), json!([]));
    p.insert("BlockUnratedItems".into(), json!([]));
    p.insert("EnableRemoteControlOfOtherUsers".into(), json!(false));
    p.insert("EnableSharedDeviceControl".into(), json!(true));
    p.insert("EnableRemoteAccess".into(), json!(true));
    p.insert("EnableLiveTvManagement".into(), json!(false));
    p.insert("EnableLiveTvAccess".into(), json!(false));
    p.insert("EnableMediaPlayback".into(), json!(true));
    p.insert("EnableAudioPlaybackTranscoding".into(), json!(allow_transcode));
    p.insert("EnableVideoPlaybackTranscoding".into(), json!(allow_transcode));
    p.insert("EnablePlaybackRemuxing".into(), json!(true));
    p.insert("ForceRemoteSourceTranscoding".into(), json!(false));
    p.insert("EnableContentDeletion".into(), json!(false));
    p.insert("EnableContentDeletionFromFolders".into(), json!([]));
    p.insert("EnableContentDownloading".into(), json!(true));
    p.insert("EnableSyncTranscoding".into(), json!(false));
    p.insert("EnableMediaConversion".into(), json!(false));
    p.insert("EnabledDevices".into(), json!([]));
    p.insert("EnableAllDevices".into(), json!(true));
    p.insert("EnabledChannels".into(), json!([]));
    p.insert("EnableAllChannels".into(), json!(true));
    p.insert("EnabledFolders".into(), json!([]));
    p.insert("EnableAllFolders".into(), json!(true));
    p.insert("InvalidLoginAttemptCount".into(), json!(0));
    p.insert("LoginAttemptsBeforeLockout".into(), json!(-1));
    p.insert("MaxActiveSessions".into(), json!(0));
    p.insert("EnablePublicSharing".into(), json!(false));
    p.insert("BlockedMediaFolders".into(), json!([]));
    p.insert("BlockedChannels".into(), json!([]));
    p.insert("RemoteClientBitrateLimit".into(), json!(0));
    p.insert(
        "AuthenticationProviderId".into(),
        json!("Jellyfin.Server.Implementations.Users.DefaultAuthenticationProvider"),
    );
    p.insert(
        "PasswordResetProviderId".into(),
        json!("Jellyfin.Server.Implementations.Users.DefaultPasswordResetProvider"),
    );
    p.insert("SyncPlayAccess".into(), json!("CreateAndJoinGroups"));
    p.insert("EnableCollectionManagement".into(), json!(false));
    p.insert("EnableSubtitleManagement".into(), json!(false));
    p.insert("EnableLyricManagement".into(), json!(false));
    let policy = Value::Object(p);
    json!({
        "Id": user.id,
        "Name": user.username,
        "ServerId": server_id,
        "HasPassword": true,
        "HasConfiguredPassword": true,
        "HasConfiguredEasyPassword": false,
        "EnableAutoLogin": false,
        "LastLoginDate": unix_to_rfc3339(now_unix()),
        "LastActivityDate": unix_to_rfc3339(now_unix()),
        "Configuration": configuration,
        "Policy": policy
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AuthByNameReq {
    pub username: String,
    #[serde(default)]
    pub pw: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

pub async fn authenticate_by_name(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<AuthByNameReq>,
) -> Response {
    let pw = req.pw.or(req.password).unwrap_or_default();
    let user: Option<UserRow> =
        sqlx::query_as("SELECT * FROM users WHERE LOWER(username) = LOWER(?)")
            .bind(req.username.trim())
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);

    let Some(user) = user else {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Invalid username or password" }))).into_response();
    };
    if !verify_password(&pw, &user.password_hash) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Invalid username or password" }))).into_response();
    }

    let auth_hdr = headers
        .get("x-emby-authorization")
        .or_else(|| headers.get(header::AUTHORIZATION))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (app, device, device_id) = parse_client_meta(auth_hdr);

    let token = new_id();
    let now = now_unix();
    let _ = sqlx::query(
        "INSERT INTO access_tokens (token, user_id, device_id, device_name, app_name, created_at, last_used_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&token)
    .bind(&user.id)
    .bind(&device_id)
    .bind(&device)
    .bind(&app)
    .bind(now)
    .bind(now)
    .execute(&state.db)
    .await;

    let settings = state.settings_snapshot().await;
    let allow_tc = settings.transcode_mode != "off";
    let user_val = user_dto(&user, &settings.server_id, allow_tc);
    Json(json!({
        "User": user_val,
        "SessionInfo": {
            "PlayState": {
                "CanSeek": false,
                "IsPaused": false,
                "IsMuted": false,
                "RepeatMode": "RepeatNone",
                "PlaybackOrder": "Default"
            },
            "AdditionalUsers": [],
            "Capabilities": {
                "PlayableMediaTypes": ["Video"],
                "SupportedCommands": [],
                "SupportsMediaControl": false,
                "SupportsPersistentIdentifier": true
            },
            "RemoteEndPoint": "",
            "PlayableMediaTypes": ["Video"],
            "Id": new_id(),
            "UserId": user.id,
            "UserName": user.username,
            "Client": if app.is_empty() { "Client".to_string() } else { app },
            "DeviceName": if device.is_empty() { "Device".to_string() } else { device },
            "DeviceId": if device_id.is_empty() { new_id() } else { device_id },
            "ApplicationVersion": "1.0.0",
            "ServerId": settings.server_id,
            "IsActive": true,
            "SupportsMediaControl": false,
            "SupportsRemoteControl": false,
            "HasCustomDeviceName": false,
            "LastActivityDate": unix_to_rfc3339(now),
            "LastPlaybackCheckIn": unix_to_rfc3339(now),
            "SupportedCommands": []
        },
        "AccessToken": token,
        "ServerId": settings.server_id
    }))
    .into_response()
}

pub async fn public_users() -> Json<Value> {
    Json(json!([]))
}

pub async fn get_users(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let settings = state.settings_snapshot().await;
    let allow_tc = settings.transcode_mode != "off";
    let rows: Vec<UserRow> = if auth.is_admin {
        sqlx::query_as("SELECT * FROM users ORDER BY created_at ASC")
            .fetch_all(&state.db)
            .await
            .unwrap_or_default()
    } else {
        sqlx::query_as("SELECT * FROM users WHERE id = ?")
            .bind(&auth.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default()
    };
    let dtos: Vec<Value> = rows
        .iter()
        .map(|u| user_dto(u, &settings.server_id, allow_tc))
        .collect();
    Json(Value::Array(dtos)).into_response()
}

pub async fn get_sessions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let device_filter = query
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("deviceId"))
        .map(|(_, v)| v.as_str())
        .filter(|s| !s.is_empty());

    let row: Option<(String, String, String, i64)> = sqlx::query_as(
        "SELECT device_id, device_name, app_name, last_used_at
         FROM access_tokens WHERE token = ?",
    )
    .bind(&auth.token)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);

    let (device_id, device_name, app_name, last_used) = row.unwrap_or_else(|| {
        (String::new(), "Device".to_string(), "Client".to_string(), now_unix())
    });
    if let Some(df) = device_filter {
        if !device_id.is_empty() && !device_id.eq_ignore_ascii_case(df) {
            return Json(json!([])).into_response();
        }
    }
    let sid = state.settings_snapshot().await.server_id;
    let ts = unix_to_rfc3339(last_used);
    Json(json!([{
        "PlayState": {
            "CanSeek": false,
            "IsPaused": false,
            "IsMuted": false,
            "RepeatMode": "RepeatNone",
            "PlaybackOrder": "Default"
        },
        "AdditionalUsers": [],
        "Capabilities": {
            "PlayableMediaTypes": ["Video"],
            "SupportedCommands": [],
            "SupportsMediaControl": false,
            "SupportsPersistentIdentifier": true
        },
        "RemoteEndPoint": "",
        "PlayableMediaTypes": ["Video"],
        "Id": auth.token,
        "UserId": auth.id,
        "UserName": auth.username,
        "Client": if app_name.is_empty() { "Client" } else { &app_name },
        "DeviceName": if device_name.is_empty() { "Device" } else { &device_name },
        "DeviceId": if device_id.is_empty() { &auth.token } else { &device_id },
        "ApplicationVersion": "1.0.0",
        "ServerId": sid,
        "IsActive": true,
        "SupportsMediaControl": false,
        "SupportsRemoteControl": false,
        "HasCustomDeviceName": false,
        "LastActivityDate": ts,
        "LastPlaybackCheckIn": ts,
        "SupportedCommands": []
    }]))
    .into_response()
}

pub async fn get_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let auth = match require_auth(&state, &headers, &query).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    fetch_user_resp(&state, &auth.id).await
}

pub async fn get_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(user_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers, &query).await {
        return r;
    }
    fetch_user_resp(&state, &user_id).await
}

async fn fetch_user_resp(state: &AppState, user_id: &str) -> Response {
    let norm_id = user_id.replace('-', "");
    let user: Option<UserRow> = sqlx::query_as("SELECT * FROM users WHERE id = ?")
        .bind(&norm_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    match user {
        Some(u) => {
            let s = state.settings_snapshot().await;
            let allow_tc = s.transcode_mode != "off";
            Json(user_dto(&u, &s.server_id, allow_tc)).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
