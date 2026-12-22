use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct UserRow {
    pub id: String,
    pub username: String,
    pub password_hash: String,
    pub is_admin: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct LibraryRow {
    pub id: String,
    pub name: String,
    pub collection_type: String,
    pub quark_fid: String,
    pub quark_path: String,
    pub last_scanned_at: Option<i64>,
    pub scan_generation: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct MediaItemRow {
    pub id: String,
    pub library_id: String,
    pub parent_id: Option<String>,
    pub series_id: Option<String>,
    pub season_id: Option<String>,
    pub item_type: String,
    pub name: String,
    pub sort_name: String,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub year: Option<i64>,
    pub premiere_date: Option<String>,
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub episode_end_number: Option<i64>,
    pub quark_fid: Option<String>,
    pub quark_parent_fid: Option<String>,
    pub virtual_path: String,
    pub container: Option<String>,
    pub file_size: i64,
    pub duration_ms: i64,
    pub video_width: Option<i64>,
    pub video_height: Option<i64>,
    pub quark_updated_at: i64,
    pub tmdb_id: Option<String>,
    pub imdb_id: Option<String>,
    pub poster_source: Option<String>,
    pub backdrop_source: Option<String>,
    pub nfo_fid: Option<String>,
    pub nfo_updated_at: i64,
    pub scrape_status: String,
    pub metadata_locked: i64,
    pub scan_generation: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct MediaSubtitleRow {
    pub id: String,
    pub item_id: String,
    pub stream_index: i64,
    pub quark_fid: String,
    pub file_name: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub codec: String,
    pub is_default: i64,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct UserDataRow {
    pub user_id: String,
    pub item_id: String,
    pub playback_position_ticks: i64,
    pub played: i64,
    pub play_count: i64,
    pub last_played_at: Option<i64>,
    pub is_favorite: i64,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct SaveTaskRow {
    pub id: String,
    pub name: String,
    pub share_url: String,
    pub pwd_id: String,
    pub passcode: String,
    pub target_fid: String,
    pub target_path: String,
    pub source_targets_json: Option<String>,
    pub library_id: Option<String>,
    pub auto_sync: i64,
    pub enabled: i64,
    pub interval_secs: i64,
    pub last_run_at: Option<i64>,
    pub last_status: Option<String>,
    pub last_message: Option<String>,
    pub last_saved_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct BgTaskRow {
    pub id: String,
    pub task_type: String,
    pub title: String,
    pub status: String,
    pub trigger_source: String,
    pub progress_current: i64,
    pub progress_total: i64,
    pub current_step: String,
    pub summary: String,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaskLogRow {
    pub id: i64,
    pub task_id: String,
    pub timestamp: i64,
    pub level: String,
    pub message: String,
}
