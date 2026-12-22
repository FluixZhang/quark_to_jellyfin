use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE, COOKIE, REFERER, SET_COOKIE, USER_AGENT};
use reqwest::Client;
use serde::Serialize;
use tokio::sync::RwLock;

use crate::quark::cache::{CachedLink, LinkCache, LinkCacheStats};
use crate::quark::models::{
    QuarkDownloadResponse, QuarkEntry, QuarkShareDetailResp, QuarkShareFile, QuarkShareSaveResp,
    QuarkShareTokenResp, QuarkSortResponse, QuarkTaskResp,
};
use crate::util::now_unix;

const QUARK_SORT_URL: &str = "https://drive-pc.quark.cn/1/clouddrive/file/sort";
const QUARK_DOWNLOAD_URL: &str = "https://drive-pc.quark.cn/1/clouddrive/file/download";
const QUARK_PLAY_URL: &str = "https://drive-pc.quark.cn/1/clouddrive/file/v2/play";

#[derive(Debug, Clone, Serialize)]
pub struct TranscodeStream {
    pub resolution: String, // "4k" | "2k" | "super" | "high" | "normal" | "low"
    pub label: String,      // "4K" | "2K" | "超清" | "高清" | "标清" | "流畅"
    pub url: String,
    pub size: u64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    #[serde(skip)]
    pub extra_cookies: Vec<String>,
}

fn resolution_rank(res: &str) -> u8 {
    match res {
        "4k" => 0,
        "2k" => 1,
        "super" => 2,
        "high" => 3,
        "normal" => 4,
        "low" => 5,
        _ => 9,
    }
}

pub fn resolution_label(res: &str) -> &'static str {
    match res {
        "4k" => "4K",
        "2k" => "2K",
        "super" => "超清",
        "high" => "高清",
        "normal" => "标清",
        "low" => "流畅",
        _ => "转码",
    }
}

/// Extract `(pwd_id, passcode)` from a Quark share URL or pasted share text.
pub fn parse_share_link(input: &str) -> anyhow::Result<(String, String)> {
    static RE_URL: OnceLock<Regex> = OnceLock::new();
    static RE_PWD_Q: OnceLock<Regex> = OnceLock::new();
    static RE_PWD_CN: OnceLock<Regex> = OnceLock::new();

    let re_url = RE_URL.get_or_init(|| Regex::new(r"pan\.quark\.cn/s/([a-zA-Z0-9_-]+)").unwrap());
    let re_pwd_q = RE_PWD_Q.get_or_init(|| Regex::new(r"(?i)[?&]pwd=([a-zA-Z0-9]{4,8})").unwrap());
    let re_pwd_cn = RE_PWD_CN.get_or_init(|| Regex::new(r"(?:提取码|密码)\s*[:：]?\s*([a-zA-Z0-9]{4,8})").unwrap());

    let pwd_id = re_url
        .captures(input)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .or_else(|| {
            let trimmed = input.trim();
            if trimmed.len() >= 8 && trimmed.len() <= 32 && trimmed.chars().all(|c| c.is_ascii_alphanumeric()) {
                Some(trimmed.to_string())
            } else {
                None
            }
        })
        .ok_or_else(|| anyhow::anyhow!("无法从输入中解析夸克分享链接 (需要 pan.quark.cn/s/...)"))?;

    let passcode = re_pwd_q
        .captures(input)
        .or_else(|| re_pwd_cn.captures(input))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();

    Ok((pwd_id, passcode))
}

#[derive(Debug, Clone)]
pub struct QuarkConfig {
    pub cookie: String,
    pub user_agent: String,
    pub referer: String,
    pub scan_rate_limit_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuarkHealth {
    pub status: String, // "unknown" | "ok" | "error" | "unconfigured"
    pub message: Option<String>,
    pub checked_at: Option<i64>,
}

impl Default for QuarkHealth {
    fn default() -> Self {
        Self {
            status: "unknown".to_string(),
            message: None,
            checked_at: None,
        }
    }
}

pub struct QuarkDriver {
    http: Client,
    config: RwLock<QuarkConfig>,
    cache: Arc<LinkCache>,
    transcode_cache: RwLock<HashMap<String, (Instant, Vec<TranscodeStream>)>>,
    health: RwLock<QuarkHealth>,
    base_api_url: String,
}

impl QuarkDriver {
    pub fn new(
        http: Client,
        config: QuarkConfig,
        cache_capacity: usize,
        cache_ttl_secs: u64,
    ) -> Self {
        let initial_health = if config.cookie.trim().is_empty() {
            QuarkHealth {
                status: "unconfigured".to_string(),
                message: Some("Quark cookie is not configured".to_string()),
                checked_at: None,
            }
        } else {
            QuarkHealth::default()
        };
        Self {
            http,
            config: RwLock::new(config),
            cache: Arc::new(LinkCache::new(cache_capacity, cache_ttl_secs)),
            transcode_cache: RwLock::new(HashMap::new()),
            health: RwLock::new(initial_health),
            base_api_url: "https://drive-pc.quark.cn".to_string(),
        }
    }

    pub async fn update_config(
        &self,
        new_cfg: QuarkConfig,
        cache_capacity: usize,
        cache_ttl_secs: u64,
    ) {
        let cookie_empty = new_cfg.cookie.trim().is_empty();
        let cookie_changed = {
            let mut guard = self.config.write().await;
            let changed = guard.cookie != new_cfg.cookie;
            *guard = new_cfg;
            changed
        };
        self.cache.reconfigure(cache_capacity, cache_ttl_secs);
        if cookie_empty {
            self.cache.clear().await;
            self.transcode_cache.write().await.clear();
            let mut h = self.health.write().await;
            *h = QuarkHealth {
                status: "unconfigured".to_string(),
                message: Some("Quark cookie is not configured".to_string()),
                checked_at: None,
            };
        } else if cookie_changed {
            self.cache.clear().await;
            self.transcode_cache.write().await.clear();
            let mut h = self.health.write().await;
            *h = QuarkHealth::default();
        }
    }

    pub async fn config_snapshot(&self) -> QuarkConfig {
        self.config.read().await.clone()
    }

    pub async fn health_snapshot(&self) -> QuarkHealth {
        self.health.read().await.clone()
    }

    pub async fn cache_stats(&self) -> LinkCacheStats {
        self.cache.stats().await
    }

    pub async fn clear_cache(&self) {
        self.cache.clear().await;
        self.transcode_cache.write().await.clear();
    }

    pub async fn invalidate_transcode_cache(&self, fid: &str) {
        self.transcode_cache.write().await.remove(fid);
    }

    pub async fn get_transcode_streams(&self, fid: &str) -> anyhow::Result<Vec<TranscodeStream>> {
        // Return cached transcode list if still fresh (15 minutes TTL; auth_key lasts ~3h)
        {
            let guard = self.transcode_cache.read().await;
            if let Some((fetched, list)) = guard.get(fid) {
                if fetched.elapsed() < Duration::from_secs(900) {
                    return Ok(list.clone());
                }
            }
        }

        let cfg = self.config_snapshot().await;
        let mut headers = Self::build_api_headers(&cfg)?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let url = if self.base_api_url == "https://drive-pc.quark.cn" {
            QUARK_PLAY_URL.to_string()
        } else {
            format!("{}/1/clouddrive/file/v2/play", self.base_api_url)
        };

        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .json(&serde_json::json!({
                "fid": fid,
                "resolutions": "normal,low,high,super,2k,4k",
                "supports": "fmp4,m3u8"
            }))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .context("failed to call Quark v2/play API")?;

        let extra_cookies: Vec<String> = resp
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(|s| s.to_string()))
            .collect();

        let raw: serde_json::Value = resp
            .json()
            .await
            .context("failed to decode Quark v2/play response")?;

        let code = raw.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        if code != 0 {
            let msg = raw.get("message").and_then(|v| v.as_str()).unwrap_or("");
            bail!("Quark v2/play failed for fid={fid}: code={code} msg={msg}");
        }

        let mut streams: Vec<TranscodeStream> = Vec::new();
        if let Some(arr) = raw
            .get("data")
            .and_then(|d| d.get("video_list"))
            .and_then(|v| v.as_array())
        {
            for item in arr {
                let res = item
                    .get("resolution")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let Some(vi) = item.get("video_info") else {
                    continue;
                };
                let play_url = vi
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if play_url.is_empty() || res.is_empty() {
                    continue;
                }
                let size = vi.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                let width = vi.get("width").and_then(|v| v.as_i64());
                let height = vi.get("height").and_then(|v| v.as_i64());
                streams.push(TranscodeStream {
                    label: resolution_label(&res).to_string(),
                    resolution: res,
                    url: play_url,
                    size,
                    width,
                    height,
                    extra_cookies: extra_cookies.clone(),
                });
            }
        }
        streams.sort_by_key(|s| resolution_rank(&s.resolution));
        self.record_health_ok().await;

        let mut guard = self.transcode_cache.write().await;
        if guard.len() >= 1024 {
            guard.clear();
        }
        guard.insert(fid.to_string(), (Instant::now(), streams.clone()));
        Ok(streams)
    }

    pub async fn get_transcode_url(
        &self,
        fid: &str,
        resolution: &str,
    ) -> anyhow::Result<TranscodeStream> {
        let streams = self.get_transcode_streams(fid).await?;
        let target = resolution.to_ascii_lowercase();
        streams
            .iter()
            .find(|s| s.resolution == target)
            .or_else(|| streams.first())
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("该视频暂无可用的转码播放源"))
    }

    pub async fn invalidate_link_if_matches(&self, fid: &str, failed_url: &str) -> bool {
        self.cache.invalidate_if_matches(fid, failed_url).await
    }

    pub fn build_download_headers(cfg: &QuarkConfig, extra_cookies: &[String]) -> anyhow::Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_str(&cfg.user_agent)?);
        headers.insert(REFERER, HeaderValue::from_str(&cfg.referer)?);
        // Merge cookies by key so fresh Set-Cookie tokens (like `__puus`) override stale values
        // instead of producing duplicate cookie names that cause Quark CDN 412 rejections.
        let mut ordered: Vec<(String, String)> = Vec::new();
        let mut upsert = |pair: &str| {
            let trimmed = pair.trim();
            if trimmed.is_empty() {
                return;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let k = k.trim().to_string();
                let v = v.trim().to_string();
                if k.is_empty() {
                    return;
                }
                if let Some(existing) = ordered.iter_mut().find(|(ek, _)| *ek == k) {
                    existing.1 = v;
                } else {
                    ordered.push((k, v));
                }
            }
        };
        for part in cfg.cookie.split(';') {
            upsert(part);
        }
        for sc in extra_cookies {
            if let Some(kv) = sc.split(';').next() {
                upsert(kv);
            }
        }
        let cookie = ordered
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if !cookie.is_empty() {
            headers.insert(COOKIE, HeaderValue::from_str(&cookie)?);
        }
        Ok(headers)
    }

    fn build_api_headers(cfg: &QuarkConfig) -> anyhow::Result<HeaderMap> {
        if cfg.cookie.trim().is_empty() {
            bail!("Quark cookie is empty; configure it in Admin UI");
        }
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, HeaderValue::from_str(cfg.cookie.trim())?);
        headers.insert(USER_AGENT, HeaderValue::from_str(&cfg.user_agent)?);
        headers.insert(REFERER, HeaderValue::from_str(&cfg.referer)?);
        headers.insert(ACCEPT, HeaderValue::from_static("application/json, text/plain, */*"));
        Ok(headers)
    }

    async fn record_health(&self, ok: bool, msg: Option<String>) {
        let mut h = self.health.write().await;
        h.status = if ok { "ok" } else { "error" }.to_string();
        h.message = msg;
        h.checked_at = Some(now_unix());
    }

    async fn record_health_ok(&self) {
        let mut h = self.health.write().await;
        if h.status != "ok" {
            h.status = "ok".to_string();
            h.message = Some("连接正常".to_string());
        }
        h.checked_at = Some(now_unix());
    }

    pub async fn list_dir_page(
        &self,
        pdir_fid: &str,
        page: u32,
        size: u32,
    ) -> anyhow::Result<(Vec<QuarkEntry>, i64)> {
        let cfg = self.config_snapshot().await;
        let headers = Self::build_api_headers(&cfg)?;
        let url = if self.base_api_url == "https://drive-pc.quark.cn" {
            QUARK_SORT_URL.to_string()
        } else {
            format!("{}/1/clouddrive/file/sort", self.base_api_url)
        };

        let resp = self
            .http
            .get(&url)
            .headers(headers)
            .query(&[
                ("pr", "ucpro"),
                ("fr", "pc"),
                ("pdir_fid", pdir_fid),
                ("_page", &page.to_string()),
                ("_size", &size.to_string()),
                ("_fetch_total", "1"),
                ("_fetch_sub_dirs", "0"),
                ("_sort", "file_type:asc,updated_at:desc"),
            ])
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .context("failed to call Quark list_dir API")?;

        let status = resp.status();
        let body: QuarkSortResponse = resp
            .json()
            .await
            .context("failed to decode Quark list_dir response")?;

        let code = body.code.unwrap_or(-1);
        if !status.is_success() || code != 0 {
            let msg = format!(
                "Quark list_dir failed: http={} code={} msg={}",
                status,
                code,
                body.message.unwrap_or_default()
            );
            if status.as_u16() == 401 || status.as_u16() == 403 || code == 40100 || code == 31001 {
                self.record_health(false, Some(msg.clone())).await;
            }
            bail!("{msg}");
        }

        self.record_health_ok().await;
        let list = body.data.map(|d| d.list).unwrap_or_default();
        let total = body.metadata.map(|m| m.total).unwrap_or(list.len() as i64);
        Ok((list, total))
    }

    pub async fn list_dir_all(&self, pdir_fid: &str) -> anyhow::Result<Vec<QuarkEntry>> {
        let mut all = Vec::new();
        let size = 100u32;
        let mut page = 1u32;
        let rate_ms = self.config.read().await.scan_rate_limit_ms;
        loop {
            let (items, total) = self.list_dir_page(pdir_fid, page, size).await?;
            let count = items.len();
            all.extend(items);
            if count < size as usize || (all.len() as i64) >= total || count == 0 {
                break;
            }
            page += 1;
            if rate_ms > 0 {
                tokio::time::sleep(Duration::from_millis(rate_ms)).await;
            }
        }
        Ok(all)
    }

    pub async fn resolve_path_fid(&self, start_fid: &str, rel_path: &str) -> anyhow::Result<Option<QuarkEntry>> {
        let parts: Vec<&str> = rel_path
            .trim()
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        if parts.is_empty() {
            return Ok(None);
        }
        let mut cur_fid = start_fid.to_string();
        let mut last: Option<QuarkEntry> = None;
        for part in parts {
            let items = self.list_dir_all(&cur_fid).await?;
            let found = items
                .into_iter()
                .find(|it| it.file_name.eq_ignore_ascii_case(part));
            match found {
                Some(entry) => {
                    cur_fid = entry.fid.clone();
                    last = Some(entry);
                }
                None => return Ok(None),
            }
        }
        Ok(last)
    }

    pub async fn test_connection(&self) -> anyhow::Result<usize> {
        match self.list_dir_page("0", 1, 20).await {
            Ok((items, total)) => {
                self.record_health(true, Some(format!("OK ({total} items in root)")))
                    .await;
                Ok(items.len())
            }
            Err(e) => {
                self.record_health(false, Some(e.to_string())).await;
                Err(e)
            }
        }
    }

    async fn fetch_download_url_uncached(&self, fid: &str) -> anyhow::Result<(String, Vec<String>)> {
        let cfg = self.config_snapshot().await;
        let mut headers = Self::build_api_headers(&cfg)?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let url = if self.base_api_url == "https://drive-pc.quark.cn" {
            QUARK_DOWNLOAD_URL.to_string()
        } else {
            format!("{}/1/clouddrive/file/download", self.base_api_url)
        };

        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .json(&serde_json::json!({ "fids": [fid] }))
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .context("failed to call Quark download API")?;

        let status = resp.status();
        let extra_cookies: Vec<String> = resp
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(|s| s.to_string()))
            .collect();

        let body: QuarkDownloadResponse = resp
            .json()
            .await
            .context("failed to decode Quark download response")?;

        let code = body.code.unwrap_or(-1);
        if !status.is_success() || code != 0 {
            let msg = format!(
                "Quark download URL failed for fid={fid}: http={} code={} msg={}",
                status,
                code,
                body.message.unwrap_or_default()
            );
            if status.as_u16() == 401 || status.as_u16() == 403 || code == 40100 || code == 31001 {
                self.record_health(false, Some(msg.clone())).await;
            }
            bail!("{msg}");
        }

        let item = body
            .data
            .into_iter()
            .find(|i| !i.download_url.is_empty())
            .with_context(|| format!("Quark returned empty download_url for fid={fid}"))?;

        self.record_health_ok().await;
        Ok((item.download_url, extra_cookies))
    }

    pub async fn get_download_link(&self, fid: &str) -> anyhow::Result<CachedLink> {
        let fid_owned = fid.to_string();
        self.cache
            .get_or_fetch(fid, || async move {
                self.fetch_download_url_uncached(&fid_owned).await
            })
            .await
    }

    pub async fn download_small_bytes(&self, fid: &str, max_bytes: usize) -> anyhow::Result<(Vec<u8>, Option<String>)> {
        let link = self.get_download_link(fid).await?;
        let cfg = self.config_snapshot().await;
        let headers = Self::build_download_headers(&cfg, &link.extra_cookies)?;
        let resp = self
            .http
            .get(&link.url)
            .headers(headers)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .context("failed to fetch small file from Quark")?;
        if !resp.status().is_success() {
            bail!("failed to fetch small file fid={fid}: http {}", resp.status());
        }
        let ct = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        if let Some(len) = resp.content_length() {
            if len as usize > max_bytes {
                bail!("file fid={fid} exceeds max_bytes ({len} > {max_bytes})");
            }
        }
        let bytes = resp.bytes().await?;
        if bytes.len() > max_bytes {
            bail!("file fid={fid} exceeds max_bytes");
        }
        Ok((bytes.to_vec(), ct))
    }

    pub async fn get_share_token(&self, pwd_id: &str, passcode: &str) -> anyhow::Result<(String, String)> {
        let cfg = self.config_snapshot().await;
        let mut headers = Self::build_api_headers(&cfg)?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let url = format!("{}/1/clouddrive/share/sharepage/token", self.base_api_url);
        let resp: QuarkShareTokenResp = self
            .http
            .post(&url)
            .headers(headers)
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .json(&serde_json::json!({ "pwd_id": pwd_id, "passcode": passcode }))
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .context("failed to call share/token")?
            .json()
            .await
            .context("failed to decode share/token")?;

        if resp.code.unwrap_or(-1) != 0 {
            bail!(
                "获取分享 stoken 失败: code={:?} msg={}",
                resp.code,
                resp.message.unwrap_or_default()
            );
        }
        let data = resp.data.ok_or_else(|| anyhow::anyhow!("share/token missing data"))?;
        if data.stoken.is_empty() {
            bail!("share/token returned empty stoken");
        }
        Ok((data.stoken, data.title))
    }

    pub async fn list_share_files(
        &self,
        pwd_id: &str,
        stoken: &str,
        pdir_fid: &str,
    ) -> anyhow::Result<Vec<QuarkShareFile>> {
        let cfg = self.config_snapshot().await;
        let mut all = Vec::new();
        let size = 100u32;
        let mut page = 1u32;
        loop {
            let headers = Self::build_api_headers(&cfg)?;
            let url = format!("{}/1/clouddrive/share/sharepage/detail", self.base_api_url);
            let resp: QuarkShareDetailResp = self
                .http
                .get(&url)
                .headers(headers)
                .query(&[
                    ("pr", "ucpro"),
                    ("fr", "pc"),
                    ("pwd_id", pwd_id),
                    ("stoken", stoken),
                    ("pdir_fid", pdir_fid),
                    ("force", "0"),
                    ("_page", &page.to_string()),
                    ("_size", &size.to_string()),
                    ("_fetch_banner", "0"),
                    ("_fetch_share", "0"),
                    ("_fetch_total", "1"),
                    ("_sort", "file_type:asc,file_name:asc"),
                ])
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .context("failed to call share/detail")?
                .json()
                .await
                .context("failed to decode share/detail")?;

            if resp.code.unwrap_or(-1) != 0 {
                bail!(
                    "获取分享目录失败: code={:?} msg={}",
                    resp.code,
                    resp.message.unwrap_or_default()
                );
            }
            let list = resp.data.map(|d| d.list).unwrap_or_default();
            let total = resp.metadata.map(|m| m.total).unwrap_or(list.len() as i64);
            let count = list.len();
            all.extend(list);
            if count < size as usize || (all.len() as i64) >= total || count == 0 {
                break;
            }
            page += 1;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(all)
    }

    pub async fn save_share_files(
        &self,
        pwd_id: &str,
        stoken: &str,
        pdir_fid: &str,
        files: &[QuarkShareFile],
        to_pdir_fid: &str,
    ) -> anyhow::Result<usize> {
        if files.is_empty() {
            return Ok(0);
        }
        let cfg = self.config_snapshot().await;
        let mut headers = Self::build_api_headers(&cfg)?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let fid_list: Vec<&str> = files.iter().map(|f| f.fid.as_str()).collect();
        let fid_token_list: Vec<&str> = files.iter().map(|f| f.share_fid_token.as_str()).collect();
        let url = format!("{}/1/clouddrive/share/sharepage/save", self.base_api_url);
        let resp: QuarkShareSaveResp = self
            .http
            .post(&url)
            .headers(headers)
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .json(&serde_json::json!({
                "fid_list": fid_list,
                "fid_token_list": fid_token_list,
                "to_pdir_fid": to_pdir_fid,
                "pwd_id": pwd_id,
                "stoken": stoken,
                "pdir_fid": pdir_fid,
                "scene": "link"
            }))
            .timeout(Duration::from_secs(25))
            .send()
            .await
            .context("failed to call share/save")?
            .json()
            .await
            .context("failed to decode share/save")?;

        if resp.code.unwrap_or(-1) != 0 {
            bail!(
                "提交转存任务失败: code={:?} msg={}",
                resp.code,
                resp.message.unwrap_or_default()
            );
        }
        let data = resp.data.ok_or_else(|| anyhow::anyhow!("share/save missing data"))?;
        if data.finish || data.task_id.is_empty() {
            return Ok(files.len());
        }

        // Poll task status
        let task_url = format!("{}/1/clouddrive/task", self.base_api_url);
        for retry in 0..40u32 {
            tokio::time::sleep(Duration::from_millis(600)).await;
            let th = Self::build_api_headers(&cfg)?;
            let tr: QuarkTaskResp = self
                .http
                .get(&task_url)
                .headers(th)
                .query(&[
                    ("pr", "ucpro"),
                    ("fr", "pc"),
                    ("task_id", data.task_id.as_str()),
                    ("retry_index", &retry.to_string()),
                ])
                .timeout(Duration::from_secs(15))
                .send()
                .await
                .context("failed to poll task")?
                .json()
                .await
                .context("failed to decode task")?;

            if tr.code.unwrap_or(-1) != 0 {
                bail!("查询转存任务失败: {}", tr.message.unwrap_or_default());
            }
            if let Some(td) = tr.data {
                match td.status {
                    2 => return Ok(files.len()),
                    3 => bail!("夸克转存任务失败 ({})", td.task_title),
                    _ => {}
                }
            }
        }
        bail!("转存任务超时 (task_id={})", data.task_id);
    }

    /// Delete files or folders in Quark Drive (moves to recycle bin via action_type=2).
    pub async fn delete_files(&self, fids: &[String]) -> anyhow::Result<()> {
        if fids.is_empty() {
            return Ok(());
        }
        let cfg = self.config_snapshot().await;
        let mut headers = Self::build_api_headers(&cfg)?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let url = format!("{}/1/clouddrive/file/delete", self.base_api_url);

        let raw: serde_json::Value = self
            .http
            .post(&url)
            .headers(headers)
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .json(&serde_json::json!({
                "action_type": 2,
                "filelist": fids,
                "exclude_fids": []
            }))
            .timeout(Duration::from_secs(25))
            .send()
            .await
            .context("failed to call Quark file/delete API")?
            .json()
            .await
            .context("failed to decode Quark file/delete response")?;

        let code = raw.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        if code != 0 {
            let msg = raw.get("message").and_then(|v| v.as_str()).unwrap_or("");
            bail!("删除夸克文件失败: code={code} msg={msg}");
        }

        let finish = raw
            .get("data")
            .and_then(|d| d.get("finish"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let task_id = raw
            .get("data")
            .and_then(|d| d.get("task_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if finish || task_id.is_empty() {
            return Ok(());
        }

        let task_url = format!("{}/1/clouddrive/task", self.base_api_url);
        for retry in 0..40u32 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let th = Self::build_api_headers(&cfg)?;
            let tr: QuarkTaskResp = self
                .http
                .get(&task_url)
                .headers(th)
                .query(&[
                    ("pr", "ucpro"),
                    ("fr", "pc"),
                    ("task_id", task_id),
                    ("retry_index", &retry.to_string()),
                ])
                .timeout(Duration::from_secs(15))
                .send()
                .await
                .context("failed to poll delete task")?
                .json()
                .await
                .context("failed to decode delete task")?;

            if tr.code.unwrap_or(-1) != 0 {
                bail!("查询删除任务失败: {}", tr.message.unwrap_or_default());
            }
            if let Some(td) = tr.data {
                match td.status {
                    2 => return Ok(()),
                    3 => bail!("夸克删除任务失败 ({})", td.task_title),
                    _ => {}
                }
            }
        }
        bail!("夸克删除任务超时 (task_id={task_id})");
    }

    /// Save files from a share link into `to_pdir_fid` recursively, skipping files that already exist.
    /// When a subdirectory with the same name already exists in the target folder, recurses into it
    /// to pick up newly added files instead of skipping the whole folder.
    pub async fn save_share_diff(
        &self,
        pwd_id: &str,
        passcode: &str,
        pdir_fid: &str,
        to_pdir_fid: &str,
        selected_fids: Option<&[String]>,
    ) -> anyhow::Result<SaveDiffResult> {
        let (stoken, title) = self.get_share_token(pwd_id, passcode).await?;
        let mut result = SaveDiffResult {
            saved: 0,
            skipped: 0,
            title,
            saved_paths: Vec::new(),
            skipped_paths: Vec::new(),
        };
        self.save_share_diff_recursive(
            pwd_id,
            &stoken,
            pdir_fid,
            to_pdir_fid,
            selected_fids,
            "",
            0,
            &mut result,
        )
        .await?;
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn save_share_diff_recursive<'a>(
        &'a self,
        pwd_id: &'a str,
        stoken: &'a str,
        share_pdir_fid: &'a str,
        to_pdir_fid: &'a str,
        selected_fids: Option<&'a [String]>,
        rel_prefix: &'a str,
        depth: usize,
        result: &'a mut SaveDiffResult,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            const MAX_DEPTH: usize = 8;
            let mut files = self.list_share_files(pwd_id, stoken, share_pdir_fid).await?;
            if depth == 0 {
                if let Some(sel) = selected_fids {
                    if !sel.is_empty() {
                        let set: HashSet<&str> = sel.iter().map(|s| s.as_str()).collect();
                        files.retain(|f| set.contains(f.fid.as_str()));
                    }
                }
            }
            let existing = self.list_dir_all(to_pdir_fid).await?;
            let mut existing_dirs: HashMap<String, String> = HashMap::new();
            let mut existing_files: HashSet<String> = HashSet::new();
            for e in existing {
                let key = e.file_name.to_ascii_lowercase();
                if e.dir {
                    existing_dirs.insert(key, e.fid);
                } else {
                    existing_files.insert(key);
                }
            }

            let mut to_save: Vec<QuarkShareFile> = Vec::new();
            let mut to_recurse: Vec<(String, String, String)> = Vec::new();

            for f in files {
                let key = f.file_name.to_ascii_lowercase();
                let rel = if rel_prefix.is_empty() {
                    f.file_name.clone()
                } else {
                    format!("{rel_prefix}/{}", f.file_name)
                };

                if f.dir {
                    if let Some(existing_dir_fid) = existing_dirs.get(&key) {
                        if depth < MAX_DEPTH {
                            to_recurse.push((f.fid, existing_dir_fid.clone(), rel));
                        } else {
                            result.skipped += 1;
                            result.skipped_paths.push(format!("{rel}/"));
                        }
                    } else {
                        result.saved_paths.push(format!("{rel}/"));
                        to_save.push(f);
                    }
                } else if existing_files.contains(&key) {
                    result.skipped += 1;
                    result.skipped_paths.push(rel);
                } else {
                    result.saved_paths.push(rel);
                    to_save.push(f);
                }
            }

            // Batch save new entries in this directory in chunks of 50
            for chunk in to_save.chunks(50) {
                result.saved += self
                    .save_share_files(pwd_id, stoken, share_pdir_fid, chunk, to_pdir_fid)
                    .await?;
            }

            // Recurse into subdirectories that already exist in target
            for (sub_share_fid, sub_target_fid, sub_rel) in to_recurse {
                self.save_share_diff_recursive(
                    pwd_id,
                    stoken,
                    &sub_share_fid,
                    &sub_target_fid,
                    None,
                    &sub_rel,
                    depth + 1,
                    result,
                )
                .await?;
            }
            Ok(())
        })
    }
}

#[derive(Debug, Clone)]
pub struct SaveDiffResult {
    pub saved: usize,
    pub skipped: usize,
    pub title: String,
    pub saved_paths: Vec<String>,
    pub skipped_paths: Vec<String>,
}
