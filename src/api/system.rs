use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use crate::state::AppState;

pub async fn info_public(State(state): State<Arc<AppState>>) -> Json<Value> {
    let s = state.settings_snapshot().await;
    Json(json!({
        "Id": s.server_id,
        "ServerName": s.server_name,
        "Version": "10.11.0",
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
        "Version": "10.11.0",
        "ProductName": "Jellyfin Server",
        "OperatingSystem": "Linux",
        "OperatingSystemDisplayName": "Linux",
        "HasPendingRestart": false,
        "IsShuttingDown": false,
        "SupportsLibraryMonitor": true,
        "WebSocketPortNumber": 8096,
        "CanSelfRestart": false,
        "CanLaunchWebBrowser": false,
        "StartupWizardCompleted": true,
        "HasUpdateAvailable": false,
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
        "CustomPrefs": {}
    }))
}
