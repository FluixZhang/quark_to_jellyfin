use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BootstrapConfig {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub auth: BootstrapAuthConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_server_name")]
    pub server_name: String,
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BootstrapAuthConfig {
    #[serde(default = "default_username")]
    pub username: String,
    #[serde(default = "default_password")]
    pub password: String,
}

fn default_host() -> String {
    "0.0.0.0".to_string()
}
fn default_port() -> u16 {
    8096
}
fn default_server_name() -> String {
    "Quark Jellyfin".to_string()
}
fn default_data_dir() -> PathBuf {
    PathBuf::from("./data")
}
fn default_username() -> String {
    "admin".to_string()
}
fn default_password() -> String {
    "change-me".to_string()
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            server_name: default_server_name(),
            data_dir: default_data_dir(),
        }
    }
}

impl Default for BootstrapAuthConfig {
    fn default() -> Self {
        Self {
            username: default_username(),
            password: default_password(),
        }
    }
}

impl Default for BootstrapConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            auth: BootstrapAuthConfig::default(),
        }
    }
}

impl BootstrapConfig {
    pub fn load() -> anyhow::Result<Self> {
        let path = std::env::var("QTJ_CONFIG").unwrap_or_else(|_| "config.toml".to_string());
        let mut cfg = if Path::new(&path).exists() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("failed to read config file {path}"))?;
            toml::from_str::<BootstrapConfig>(&text)
                .with_context(|| format!("failed to parse config file {path}"))?
        } else {
            BootstrapConfig::default()
        };

        if let Ok(v) = std::env::var("QTJ_HOST") {
            if !v.is_empty() {
                cfg.server.host = v;
            }
        }
        if let Ok(v) = std::env::var("QTJ_PORT") {
            if let Ok(p) = v.parse::<u16>() {
                cfg.server.port = p;
            }
        }
        if let Ok(v) = std::env::var("QTJ_SERVER_NAME") {
            if !v.is_empty() {
                cfg.server.server_name = v;
            }
        }
        if let Ok(v) = std::env::var("QTJ_DATA_DIR") {
            if !v.is_empty() {
                cfg.server.data_dir = PathBuf::from(v);
            }
        }
        if let Ok(v) = std::env::var("QTJ_ADMIN_USER") {
            if !v.is_empty() {
                cfg.auth.username = v;
            }
        }
        if let Ok(v) = std::env::var("QTJ_ADMIN_PASSWORD") {
            if !v.is_empty() {
                cfg.auth.password = v;
            }
        }
        Ok(cfg)
    }

    pub fn db_path(&self) -> PathBuf {
        self.server.data_dir.join("quark_jellyfin.db")
    }

    pub fn images_dir(&self) -> PathBuf {
        self.server.data_dir.join("images")
    }

    pub fn subtitles_dir(&self) -> PathBuf {
        self.server.data_dir.join("subtitles")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeSettings {
    pub server_id: String,
    pub server_name: String,
    // Quark settings
    pub quark_cookie: String,
    pub quark_user_agent: String,
    pub quark_referer: String,
    pub link_cache_ttl_secs: u64,
    pub link_cache_capacity: usize,
    pub scan_rate_limit_ms: u64,
    // Streaming proxy settings (proxy-only for internal network)
    pub proxy_connect_timeout_secs: u64,
    pub proxy_max_concurrent: usize,
    pub proxy_chunk_size_mb: usize,
    pub proxy_chunk_concurrency: usize, // 0 disables chunked prefetch (raw passthrough)
    pub proxy_cache_size_mb: usize,
    pub proxy_cache_idle_clear_secs: u64,
    pub proxy_rate_limit_mbps: u64, // 0 = unlimited, MB/s per active stream
    pub enable_transcode_sources: bool,
    pub enable_audio_transcode: bool,
    // Adaptive bitrate transcoding (MaxStreamingBitrate)
    pub transcode_mode: String,       // hybrid | quark_only | local_only | off
    pub ffmpeg_max_concurrent: usize, // 1..=4 (default 1)
    pub ffmpeg_max_threads: usize,    // 1..=16 (default 4)
    pub ffmpeg_max_height: u32,       // 360..=2160 (default 1080)
    // Sync settings
    pub scan_interval_secs: u64,
    pub webhook_debounce_secs: u64,
    pub webhook_delay_secs: u64,
    // Metadata settings
    pub tmdb_api_key: String,
    pub tmdb_base_url: String,
    // OpenSubtitles settings
    pub opensubtitles_api_key: String,
    pub opensubtitles_username: String,
    pub opensubtitles_password: String,
    pub opensubtitles_languages: String,
}

pub const DEFAULT_QUARK_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch";
pub const DEFAULT_QUARK_REFERER: &str = "https://pan.quark.cn/";
pub const DEFAULT_TMDB_BASE_URL: &str = "https://api.themoviedb.org/3";

impl RuntimeSettings {
    pub fn defaults(server_id: String, server_name: String) -> Self {
        Self {
            server_id,
            server_name,
            quark_cookie: String::new(),
            quark_user_agent: DEFAULT_QUARK_UA.to_string(),
            quark_referer: DEFAULT_QUARK_REFERER.to_string(),
            link_cache_ttl_secs: 600,
            link_cache_capacity: 2048,
            scan_rate_limit_ms: 200,
            proxy_connect_timeout_secs: 15,
            proxy_max_concurrent: 64,
            proxy_chunk_size_mb: 8,
            proxy_chunk_concurrency: 4,
            proxy_cache_size_mb: 256,
            proxy_cache_idle_clear_secs: 600,
            proxy_rate_limit_mbps: 0,
            enable_transcode_sources: false,
            enable_audio_transcode: false,
            transcode_mode: "hybrid".to_string(),
            ffmpeg_max_concurrent: 1,
            ffmpeg_max_threads: 4,
            ffmpeg_max_height: 1080,
            scan_interval_secs: 3600,
            webhook_debounce_secs: 15,
            webhook_delay_secs: 3,
            tmdb_api_key: String::new(),
            tmdb_base_url: DEFAULT_TMDB_BASE_URL.to_string(),
            opensubtitles_api_key: String::new(),
            opensubtitles_username: String::new(),
            opensubtitles_password: String::new(),
            opensubtitles_languages: "zh-cn,zh-tw,en".to_string(),
        }
    }
}
