mod admin;
mod api;
mod config;
mod db;
mod library;
mod quark;
mod state;
mod streaming;
mod tasks;
mod util;

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Router, ServiceExt};
use std::convert::Infallible;
use std::task::{Context as TaskContext, Poll};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, RwLock, Semaphore};
use tower::Service;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::config::BootstrapConfig;
use crate::db::models::LibraryRow;
use crate::library::scanner::spawn_sync;
use crate::library::scraper::spawn_scrape_worker;
use crate::quark::{QuarkConfig, QuarkDriver};
use crate::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "quark_to_jellyfin=info,tower_http=info".into()),
        )
        .init();

    let bootstrap = BootstrapConfig::load()?;
    let pool = db::init_db(&bootstrap.db_path(), &bootstrap).await?;
    let runtime = db::settings::load_runtime_settings(&pool, &bootstrap).await?;

    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(32)
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .context("failed to build reqwest client")?;

    let quark = Arc::new(QuarkDriver::new(
        http.clone(),
        QuarkConfig {
            cookie: runtime.quark_cookie.clone(),
            user_agent: runtime.quark_user_agent.clone(),
            referer: runtime.quark_referer.clone(),
            scan_rate_limit_ms: runtime.scan_rate_limit_ms,
        },
        runtime.link_cache_capacity,
        runtime.link_cache_ttl_secs,
    ));

    let ffmpeg_version = probe_ffmpeg_version().await;
    match &ffmpeg_version {
        Some(v) => tracing::info!("ffmpeg detected: {v}"),
        None => tracing::warn!("ffmpeg not found; server-side audio transcoding will be unavailable"),
    }

    let max_conc = runtime.proxy_max_concurrent.max(1);
    let cache_bytes = runtime.proxy_cache_size_mb * 1024 * 1024;
    let hls_max_conc = runtime.ffmpeg_max_concurrent.clamp(1, 4);
    let state = Arc::new(AppState {
        started_at: Instant::now(),
        listen_port: bootstrap.server.port,
        ffmpeg_version,
        images_dir: bootstrap.images_dir(),
        subtitles_dir: bootstrap.subtitles_dir(),
        db: pool,
        http,
        settings: RwLock::new(runtime),
        quark,
        chunk_cache: Arc::new(streaming::chunked::ChunkCache::new(cache_bytes)),
        hls_manager: Arc::new(streaming::hls::HlsSessionManager::new(hls_max_conc)),
        proxy_semaphore: RwLock::new(Arc::new(Semaphore::new(max_conc))),
        active_streams: RwLock::new(HashMap::new()),
        scan_locks: Mutex::new(HashMap::new()),
        webhook_debouncers: Mutex::new(HashMap::new()),
        scrape_notify: Notify::new(),
        log_seq: AtomicU64::new(0),
        logs: RwLock::new(VecDeque::new()),
        tasks: tasks::TaskTracker::new(),
        quark_rx_bytes: AtomicU64::new(0),
        proxy_tx_bytes: AtomicU64::new(0),
        net_history: RwLock::new(VecDeque::with_capacity(2048)),
    });

    // Background 5s network speed sampler (retains up to 24 hours)
    spawn_net_sampler(state.clone());

    // Background idle chunk cache reaper (clears cache after configured idle period with no active streams)
    spawn_chunk_cache_reaper(state.clone());

    // Background initial Quark connectivity check so dashboard does not stay "unknown"
    if !state.settings_snapshot().await.quark_cookie.trim().is_empty() {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = st.quark.test_connection().await;
        });
    }

    // Background metadata scrape worker
    spawn_scrape_worker(state.clone());

    // Background scheduled fallback scanner
    spawn_scheduler(state.clone());

    // Background auto-save subscription scheduler
    admin::save::spawn_save_scheduler(state.clone());

    let jf = api::jellyfin_routes();
    let fb_state = state.clone();
    let app = Router::new()
        .merge(admin::admin_routes())
        .nest("/emby", jf.clone())
        .merge(jf)
        .fallback(move |method: axum::http::Method, uri: axum::http::Uri| {
            let st = fb_state.clone();
            async move {
                let path = uri.path();
                if path == "/socket" || path == "/embywebsocket" || path == "/emby/socket" {
                    return (StatusCode::NOT_IMPLEMENTED, "WebSocket not enabled");
                }
                tracing::warn!(method = %method, uri = %uri, "404 Not Found");
                st.push_log("warn", "http", format!("404 {method} {uri}")).await;
                (StatusCode::NOT_FOUND, "Not Found")
            }
        })
        .with_state(state)
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
        .layer(TraceLayer::new_for_http());

    let addr: SocketAddr = format!("{}:{}", bootstrap.server.host, bootstrap.server.port)
        .parse()
        .context("invalid listen address")?;
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind {addr}"))?;

    tracing::info!("Listening on http://{addr} (Admin UI: http://{addr}/admin)");
    let svc = LowercaseJellyfinService(app);
    axum::serve(
        listener,
        svc.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

/// Lowercases the URI path for all non-`/admin` routes before Axum route matching,
/// preserving query strings verbatim so Jellyfin/Emby clients using arbitrary casing
/// (`/Items/...`, `/items/...`, `/Emby/...`) always match canonical lowercase routes.
#[derive(Clone)]
struct LowercaseJellyfinService(Router);

impl Service<Request> for LowercaseJellyfinService {
    type Response = Response;
    type Error = Infallible;
    type Future = <Router as Service<Request>>::Future;

    fn poll_ready(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<(), Self::Error>> {
        <Router as Service<Request>>::poll_ready(&mut self.0, cx)
    }

    fn call(&mut self, mut req: Request) -> Self::Future {
        let uri = req.uri();
        let path = uri.path();
        if !path.starts_with("/admin") && path.bytes().any(|b| b.is_ascii_uppercase()) {
            let lower = path.to_ascii_lowercase();
            let new_pq = match uri.query() {
                Some(q) => format!("{lower}?{q}"),
                None => lower,
            };
            if let Ok(pq) = new_pq.parse::<axum::http::uri::PathAndQuery>() {
                let mut parts = uri.clone().into_parts();
                parts.path_and_query = Some(pq);
                if let Ok(new_uri) = axum::http::Uri::from_parts(parts) {
                    *req.uri_mut() = new_uri;
                }
            }
        }
        self.0.call(req)
    }
}

fn spawn_net_sampler(state: Arc<AppState>) {
    use std::sync::atomic::Ordering;
    const INTERVAL_SECS: u64 = 5;
    const MAX_SAMPLES: usize = (24 * 3600) / INTERVAL_SECS as usize; // 17,280 (24h)

    tokio::spawn(async move {
        let mut prev_rx = state.quark_rx_bytes.load(Ordering::Relaxed);
        let mut prev_tx = state.proxy_tx_bytes.load(Ordering::Relaxed);
        {
            let mut hist = state.net_history.write().await;
            hist.push_back(state::NetSample {
                ts: util::now_unix(),
                rx_bps: 0,
                tx_bps: 0,
            });
        }
        let mut ticker = tokio::time::interval(Duration::from_secs(INTERVAL_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await; // consume immediate tick
        loop {
            ticker.tick().await;
            let cur_rx = state.quark_rx_bytes.load(Ordering::Relaxed);
            let cur_tx = state.proxy_tx_bytes.load(Ordering::Relaxed);
            let rx_bps = cur_rx.saturating_sub(prev_rx) / INTERVAL_SECS;
            let tx_bps = cur_tx.saturating_sub(prev_tx) / INTERVAL_SECS;
            prev_rx = cur_rx;
            prev_tx = cur_tx;

            let mut hist = state.net_history.write().await;
            if hist.len() >= MAX_SAMPLES {
                hist.pop_front();
            }
            hist.push_back(state::NetSample {
                ts: util::now_unix(),
                rx_bps,
                tx_bps,
            });
        }
    });
}

fn spawn_chunk_cache_reaper(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut idle_since: Option<Instant> = None;
        let mut ticker = tokio::time::interval(Duration::from_secs(10));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await; // consume immediate tick
        loop {
            ticker.tick().await;
            // Reap idle local FFmpeg HLS transcode sessions
            state.hls_manager.reap_idle(&state).await;
            // Prune stale HLS entries (> 45s) and idle ping-pong play entries (> 12s without active handle)
            {
                let now = util::now_unix();
                let mut guard = state.active_streams.write().await;
                guard.retain(|k, (info, handle)| {
                    if k.starts_with("hls:") && now.saturating_sub(info.started_at) > 45 {
                        return false;
                    }
                    if k.starts_with("play:") && handle.is_none() && now.saturating_sub(info.started_at) > 12 {
                        return false;
                    }
                    true
                });
            }
            let has_active = !state.active_streams.read().await.is_empty();
            if has_active {
                idle_since = None;
                continue;
            }
            let idle_secs = state.settings_snapshot().await.proxy_cache_idle_clear_secs;
            if idle_secs == 0 {
                idle_since = None;
                continue;
            }
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed().as_secs() >= idle_secs {
                let st = state.chunk_cache.stats().await;
                if st.entries > 0 || st.used_bytes > 0 || st.hits > 0 || st.misses > 0 {
                    state.chunk_cache.clear().await;
                    tracing::info!(
                        idle_secs,
                        cleared_entries = st.entries,
                        cleared_bytes = st.used_bytes,
                        "Cleared chunk cache after idle timeout"
                    );
                    state
                        .push_log(
                            "info",
                            "cache",
                            format!("无活跃连接已超过 {idle_secs} 秒，已自动清空视频分片缓存（释放 {} 块）", st.entries),
                        )
                        .await;
                }
            }
        }
    });
}

fn spawn_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        loop {
            let interval = state.settings_snapshot().await.scan_interval_secs;
            if interval == 0 {
                tokio::time::sleep(Duration::from_secs(60)).await;
                continue;
            }
            tokio::time::sleep(Duration::from_secs(interval.max(60))).await;
            let s = state.settings_snapshot().await;
            if s.scan_interval_secs == 0 || s.quark_cookie.trim().is_empty() {
                continue;
            }
            let libs: Vec<LibraryRow> = sqlx::query_as("SELECT * FROM libraries")
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
            for lib in libs {
                spawn_sync(state.clone(), lib.id, None, None, "schedule".to_string());
            }
        }
    });
}

async fn probe_ffmpeg_version() -> Option<String> {
    let out = tokio::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Shutting down...");
}
