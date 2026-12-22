use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarkEntry {
    pub fid: String,
    pub file_name: String,
    #[serde(default)]
    pub pdir_fid: String,
    #[serde(default)]
    pub dir: bool,
    #[serde(default)]
    pub file: bool,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub format_type: String,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub duration: i64,
    pub video_width: Option<i64>,
    pub video_height: Option<i64>,
    pub thumbnail: Option<String>,
    pub big_thumbnail: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct QuarkSortResponse {
    pub status: Option<i64>,
    pub code: Option<i64>,
    pub message: Option<String>,
    pub data: Option<QuarkSortData>,
    pub metadata: Option<QuarkSortMetadata>,
}

#[derive(Debug, Deserialize)]
pub struct QuarkSortData {
    #[serde(default)]
    pub list: Vec<QuarkEntry>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct QuarkSortMetadata {
    #[serde(rename = "_total", default)]
    pub total: i64,
    #[serde(rename = "_count", default)]
    pub count: i64,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct QuarkDownloadResponse {
    pub status: Option<i64>,
    pub code: Option<i64>,
    pub message: Option<String>,
    #[serde(default)]
    pub data: Vec<QuarkDownloadItem>,
}

#[derive(Debug, Deserialize)]
pub struct QuarkDownloadItem {
    #[allow(dead_code)]
    pub fid: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub download_url: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarkShareFile {
    pub fid: String,
    pub file_name: String,
    #[serde(default)]
    pub dir: bool,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub share_fid_token: String,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Deserialize)]
pub struct QuarkShareTokenResp {
    pub code: Option<i64>,
    pub message: Option<String>,
    pub data: Option<QuarkShareTokenData>,
}

#[derive(Debug, Deserialize)]
pub struct QuarkShareTokenData {
    #[serde(default)]
    pub stoken: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Deserialize)]
pub struct QuarkShareDetailResp {
    pub code: Option<i64>,
    pub message: Option<String>,
    pub data: Option<QuarkShareDetailData>,
    pub metadata: Option<QuarkSortMetadata>,
}

#[derive(Debug, Deserialize)]
pub struct QuarkShareDetailData {
    #[serde(default)]
    pub list: Vec<QuarkShareFile>,
}

#[derive(Debug, Deserialize)]
pub struct QuarkShareSaveResp {
    pub code: Option<i64>,
    pub message: Option<String>,
    pub data: Option<QuarkShareSaveData>,
}

#[derive(Debug, Deserialize)]
pub struct QuarkShareSaveData {
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub finish: bool,
}

#[derive(Debug, Deserialize)]
pub struct QuarkTaskResp {
    pub code: Option<i64>,
    pub message: Option<String>,
    pub data: Option<QuarkTaskData>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct QuarkTaskData {
    #[serde(default)]
    pub status: i64, // 2 = finished, 3 = failed
    #[serde(default)]
    pub task_title: String,
    pub save_as: Option<serde_json::Value>,
}
