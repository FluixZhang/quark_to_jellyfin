use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{Mutex, Notify, RwLock};

#[derive(Debug, Clone)]
pub struct CachedLink {
    pub url: String,
    pub extra_cookies: Vec<String>,
    pub expires_at: Instant,
    pub last_access: Instant,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkCacheStats {
    pub entries: usize,
    pub capacity: usize,
    pub ttl_secs: u64,
    pub hits: u64,
    pub misses: u64,
    pub hit_rate: f64,
}

pub struct LinkCache {
    entries: RwLock<HashMap<String, CachedLink>>,
    inflight: Mutex<HashMap<String, Arc<Notify>>>,
    ttl_secs: AtomicU64,
    capacity: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl LinkCache {
    pub fn new(capacity: usize, ttl_secs: u64) -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            inflight: Mutex::new(HashMap::new()),
            ttl_secs: AtomicU64::new(ttl_secs.max(10)),
            capacity: AtomicU64::new(capacity.max(16) as u64),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn reconfigure(&self, capacity: usize, ttl_secs: u64) {
        self.capacity.store(capacity.max(16) as u64, Ordering::Relaxed);
        self.ttl_secs.store(ttl_secs.max(10), Ordering::Relaxed);
    }

    pub async fn get_or_fetch<F, Fut>(
        &self,
        fid: &str,
        fetch: F,
    ) -> anyhow::Result<CachedLink>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = anyhow::Result<(String, Vec<String>)>>,
    {
        if let Some(hit) = self.try_get(fid).await {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(hit);
        }

        // Singleflight: if another task is already fetching this fid, wait for it
        loop {
            let existing = {
                let mut map = self.inflight.lock().await;
                if let Some(notify) = map.get(fid) {
                    Some(notify.clone())
                } else {
                    map.insert(fid.to_string(), Arc::new(Notify::new()));
                    None
                }
            };

            if let Some(notify) = existing {
                notify.notified().await;
                if let Some(hit) = self.try_get(fid).await {
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    return Ok(hit);
                }
                // Previous fetch failed or evicted; loop to try again
                continue;
            }
            break;
        }

        self.misses.fetch_add(1, Ordering::Relaxed);
        let result = fetch().await;

        let notify = {
            let mut map = self.inflight.lock().await;
            map.remove(fid)
        };

        let out = match result {
            Ok((url, extra_cookies)) => {
                let now = Instant::now();
                let ttl = Duration::from_secs(self.ttl_secs.load(Ordering::Relaxed));
                let link = CachedLink {
                    url,
                    extra_cookies,
                    expires_at: now + ttl,
                    last_access: now,
                };
                self.insert(fid.to_string(), link.clone()).await;
                Ok(link)
            }
            Err(e) => Err(e),
        };

        if let Some(n) = notify {
            n.notify_waiters();
        }
        out
    }

    async fn try_get(&self, fid: &str) -> Option<CachedLink> {
        let now = Instant::now();
        {
            let map = self.entries.read().await;
            if let Some(entry) = map.get(fid) {
                if entry.expires_at > now {
                    return Some(entry.clone());
                }
            } else {
                return None;
            }
        }
        // Expired: remove
        let mut map = self.entries.write().await;
        if map.get(fid).is_some_and(|e| e.expires_at <= now) {
            map.remove(fid);
        }
        None
    }

    async fn insert(&self, fid: String, link: CachedLink) {
        let cap = self.capacity.load(Ordering::Relaxed) as usize;
        let now = Instant::now();
        let mut map = self.entries.write().await;
        map.retain(|_, v| v.expires_at > now);
        if map.len() >= cap && !map.contains_key(&fid) {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, v)| v.last_access)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(fid, link);
    }

    /// Only invalidate if the cached URL still matches the failed URL (avoids refresh storms).
    pub async fn invalidate_if_matches(&self, fid: &str, failed_url: &str) -> bool {
        let mut map = self.entries.write().await;
        if map.get(fid).is_some_and(|e| e.url == failed_url) {
            map.remove(fid);
            return true;
        }
        false
    }

    pub async fn clear(&self) {
        self.entries.write().await.clear();
    }

    pub async fn stats(&self) -> LinkCacheStats {
        let now = Instant::now();
        let entries = {
            let map = self.entries.read().await;
            map.values().filter(|v| v.expires_at > now).count()
        };
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits + misses;
        LinkCacheStats {
            entries,
            capacity: self.capacity.load(Ordering::Relaxed) as usize,
            ttl_secs: self.ttl_secs.load(Ordering::Relaxed),
            hits,
            misses,
            hit_rate: if total == 0 {
                0.0
            } else {
                (hits as f64) / (total as f64)
            },
        }
    }
}
