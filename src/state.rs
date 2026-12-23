use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Instant;

use reqwest::Client;
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::{Mutex, Notify, RwLock, Semaphore};
use tokio::task::AbortHandle;

use crate::config::RuntimeSettings;
use crate::quark::QuarkDriver;

#[derive(Debug, Clone, Serialize)]
pub struct ActiveStreamInfo {
    pub id: String,
    #[serde(skip_serializing)]
    pub fid: String,
    pub item_id: String,
    pub item_name: String,
    pub user_id: String,
    pub client_ip: String,
    pub range: Option<String>,
    pub file_size: u64,
    pub range_start: u64,
    pub range_end: u64,
    pub user_agent: String,
    pub bytes_sent: u64,
    pub cached_bytes: u64,
    pub cached_ranges: Vec<[u64; 2]>,
    pub started_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub seq: u64,
    pub timestamp: i64,
    pub level: String,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct NetSample {
    pub ts: i64,
    pub rx_bps: u64,
    pub tx_bps: u64,
}

pub struct AppState {
    pub started_at: Instant,
    pub listen_port: u16,
    pub ffmpeg_version: Option<String>,
    pub images_dir: PathBuf,
    pub subtitles_dir: PathBuf,
    pub db: SqlitePool,
    pub http: Client,
    pub settings: RwLock<RuntimeSettings>,
    pub quark: Arc<QuarkDriver>,
    pub chunk_cache: Arc<crate::streaming::chunked::ChunkCache>,
    pub hls_manager: Arc<crate::streaming::hls::HlsSessionManager>,
    pub proxy_semaphore: RwLock<Arc<Semaphore>>,
    pub active_streams: RwLock<HashMap<String, (ActiveStreamInfo, Option<AbortHandle>)>>,
    /// Per-library mutex so only one scan runs per library at a time
    pub scan_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Debounce handles for webhook triggers keyed by "lib_id:fid_or_all"
    pub webhook_debouncers: Mutex<HashMap<String, AbortHandle>>,
    /// Notify background scrape worker
    pub scrape_notify: Notify,
    /// In-memory ring buffer of recent warn/error/info events for Admin UI
    pub log_seq: AtomicU64,
    pub logs: RwLock<VecDeque<LogEntry>>,
    /// Unified background task cancellation tracker
    pub tasks: crate::tasks::TaskTracker,
    /// Cumulative bytes downloaded from Quark upstream
    pub quark_rx_bytes: AtomicU64,
    /// Cumulative bytes transmitted to streaming clients
    pub proxy_tx_bytes: AtomicU64,
    /// Rolling 24-hour network speed history (5s samples, max 17,280 entries)
    pub net_history: RwLock<VecDeque<NetSample>>,
}

impl AppState {
    pub async fn get_library_lock(&self, library_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.scan_locks.lock().await;
        map.entry(library_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub async fn push_log(&self, level: &str, target: &str, message: impl Into<String>) {
        let seq = self.log_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let entry = LogEntry {
            seq,
            timestamp: crate::util::now_unix(),
            level: level.to_string(),
            target: target.to_string(),
            message: message.into(),
        };
        let mut q = self.logs.write().await;
        if q.len() >= 200 {
            q.pop_front();
        }
        q.push_back(entry);
    }

    pub async fn settings_snapshot(&self) -> RuntimeSettings {
        self.settings.read().await.clone()
    }
}
