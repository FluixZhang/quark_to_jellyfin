use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use crate::state::AppState;

pub const JELLYFIN_VERSION: &str = "12.4.0";

pub async fn info_public(State(state): State<Arc<AppState>>) -> Json<Value> {
    let s = state.settings_snapshot().await;
    Json(json!({
        "Id": s.server_id,
        "ServerName": s.server_name,
        "Version": JELLYFIN_VERSION,
        "ProductName": "Jellyfin Server",
        "OperatingSystem": "Linux",
        "StartupWizardCompleted": true,
        "LocalAddress": ""
    }))
}

pub async fn info(State(state): State<Arc<AppState>>) -> Json<Value> {
    let s = state.settings_snapshot().await;
    Json(json!({
        "Id": s.server_id,
        "ServerName": s.server_name,
        "Version": JELLYFIN_VERSION,
        "ProductName": "Jellyfin Server",
        "OperatingSystem": "Linux",
        "OperatingSystemDisplayName": "Linux",
        "HasPendingRestart": false,
        "IsShuttingDown": false,
        "SupportsLibraryMonitor": true,
        "WebSocketPortNumber": state.listen_port,
        "CanSelfRestart": false,
        "CanLaunchWebBrowser": false,
        "StartupWizardCompleted": true,
        "HasUpdateAvailable": false,
        "EncoderLocation": "System",
        "SystemArchitecture": "X64",
        "LocalAddress": "",
        "ProgramDataPath": "/app/data",
        "WebPath": "",
        "ItemsByNamePath": "",
        "CachePath": "",
        "LogPath": "",
        "InternalMetadataPath": "",
        "TranscodingTempPath": "",
        "CastReceiverApplications": [],
        "CompletedInstallations": []
    }))
}

pub async fn storage_info() -> Json<Value> {
    let folder = |path: &str| {
        json!({
            "Path": path,
            "FreeSpace": 0,
            "UsedSpace": 0
        })
    };
    Json(json!({
        "ProgramDataFolder": folder("/app/data"),
        "WebFolder": folder("/app/web"),
        "ImageCacheFolder": folder("/app/data/images"),
        "CacheFolder": folder("/app/data/cache"),
        "LogFolder": folder("/app/data/log"),
        "InternalMetadataFolder": folder("/app/data/metadata"),
        "TranscodingTempFolder": folder("/tmp"),
        "Libraries": []
    }))
}

pub async fn ping() -> &'static str {
    "\"Jellyfin Server\""
}

pub async fn utc_time() -> Json<Value> {
    let now = chrono::Utc::now().to_rfc3339();
    Json(json!({
        "RequestReceptionTime": now,
        "ResponseTransmissionTime": now
    }))
}

pub async fn endpoint() -> Json<Value> {
    Json(json!({
        "IsLocal": true,
        "IsInNetwork": true
    }))
}

pub async fn branding() -> Json<Value> {
    Json(json!({
        "LoginDisclaimer": "",
        "CustomCss": "",
        "SplashscreenEnabled": false
    }))
}

pub async fn branding_css() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static("text/css; charset=utf-8"))],
        "",
    )
}

pub async fn bitrate_test(Query(query): Query<HashMap<String, String>>) -> impl IntoResponse {
    let size = query
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("size"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(102_400)
        .clamp(1, 10_000_000);
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        )],
        vec![0u8; size],
    )
}

pub async fn quick_connect_enabled() -> Json<bool> {
    Json(false)
}

pub async fn empty_array() -> Json<Value> {
    Json(json!([]))
}

pub async fn ok_empty() -> impl IntoResponse {
    StatusCode::NO_CONTENT
}

pub async fn display_prefs() -> Json<Value> {
    Json(json!({
        "Id": "usersettings",
        "SortBy": "SortName",
        "SortOrder": "Ascending",
        "RememberIndexing": false,
        "RememberSorting": false,
        "PrimaryImageHeight": 250,
        "PrimaryImageWidth": 250,
        "ScrollDirection": "Horizontal",
        "ShowBackdrop": true,
        "ShowSidebar": false,
        "Client": "emby",
        "CustomPrefs": {}
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jellyfin_version_matches_sdk_12_requirement() {
        let parts: Vec<u32> = JELLYFIN_VERSION
            .split('.')
            .map(|p| p.parse::<u32>().expect("numeric version segment"))
            .collect();
        assert!(parts.len() == 3 || parts.len() == 4);
        assert!(parts[0] >= 12);
    }

    #[tokio::test]
    async fn display_prefs_contains_required_sdk_fields() {
        let Json(v) = display_prefs().await;
        for key in [
            "RememberIndexing",
            "PrimaryImageHeight",
            "PrimaryImageWidth",
            "CustomPrefs",
            "ScrollDirection",
            "ShowBackdrop",
            "RememberSorting",
            "SortOrder",
            "ShowSidebar",
        ] {
            assert!(v.get(key).is_some(), "missing required DisplayPreferencesDto field {key}");
        }
    }

    #[tokio::test]
    async fn storage_info_contains_required_sdk_fields() {
        let Json(v) = storage_info().await;
        for key in [
            "ProgramDataFolder",
            "WebFolder",
            "ImageCacheFolder",
            "CacheFolder",
            "LogFolder",
            "InternalMetadataFolder",
            "TranscodingTempFolder",
            "Libraries",
        ] {
            assert!(v.get(key).is_some(), "missing required SystemStorageDto field {key}");
        }
    }
}
