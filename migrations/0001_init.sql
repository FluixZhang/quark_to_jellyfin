PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    is_admin INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS access_tokens (
    token TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL DEFAULT '',
    device_name TEXT NOT NULL DEFAULT '',
    app_name TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    key_preview TEXT NOT NULL,
    key_raw TEXT,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER
);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS libraries (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    collection_type TEXT NOT NULL DEFAULT 'mixed', -- movies | tvshows | mixed
    quark_fid TEXT NOT NULL,
    quark_path TEXT NOT NULL DEFAULT '/',
    last_scanned_at INTEGER,
    scan_generation INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS media_items (
    id TEXT PRIMARY KEY,
    library_id TEXT NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
    parent_id TEXT,
    series_id TEXT,
    season_id TEXT,
    item_type TEXT NOT NULL, -- Folder | Movie | Series | Season | Episode
    name TEXT NOT NULL,
    sort_name TEXT NOT NULL,
    original_title TEXT,
    overview TEXT,
    year INTEGER,
    premiere_date TEXT,
    season_number INTEGER,
    episode_number INTEGER,
    episode_end_number INTEGER,
    quark_fid TEXT,
    quark_parent_fid TEXT,
    virtual_path TEXT NOT NULL,
    container TEXT,
    file_size INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    video_width INTEGER,
    video_height INTEGER,
    quark_updated_at INTEGER NOT NULL DEFAULT 0,
    tmdb_id TEXT,
    imdb_id TEXT,
    poster_source TEXT,     -- quark:<fid> | tmdb:<path> | url:<url>
    backdrop_source TEXT,
    nfo_fid TEXT,
    nfo_updated_at INTEGER NOT NULL DEFAULT 0,
    scrape_status TEXT NOT NULL DEFAULT 'pending', -- pending | done | failed | locked
    metadata_locked INTEGER NOT NULL DEFAULT 0,
    scan_generation INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_media_items_quark_fid
    ON media_items(library_id, quark_fid) WHERE quark_fid IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_media_items_library_type
    ON media_items(library_id, item_type);
CREATE INDEX IF NOT EXISTS idx_media_items_parent
    ON media_items(parent_id);
CREATE INDEX IF NOT EXISTS idx_media_items_series
    ON media_items(series_id, season_number, episode_number);
CREATE INDEX IF NOT EXISTS idx_media_items_path
    ON media_items(library_id, virtual_path);
CREATE INDEX IF NOT EXISTS idx_media_items_scrape
    ON media_items(scrape_status);

CREATE TABLE IF NOT EXISTS media_subtitles (
    id TEXT PRIMARY KEY,
    item_id TEXT NOT NULL REFERENCES media_items(id) ON DELETE CASCADE,
    stream_index INTEGER NOT NULL,
    quark_fid TEXT NOT NULL,
    file_name TEXT NOT NULL,
    language TEXT,
    title TEXT,
    codec TEXT NOT NULL,
    is_default INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_media_subtitles_item
    ON media_subtitles(item_id);

CREATE TABLE IF NOT EXISTS user_data (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    item_id TEXT NOT NULL REFERENCES media_items(id) ON DELETE CASCADE,
    playback_position_ticks INTEGER NOT NULL DEFAULT 0,
    played INTEGER NOT NULL DEFAULT 0,
    play_count INTEGER NOT NULL DEFAULT 0,
    last_played_at INTEGER,
    is_favorite INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, item_id)
);

CREATE TABLE IF NOT EXISTS sync_jobs (
    id TEXT PRIMARY KEY,
    library_id TEXT NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
    target_fid TEXT,
    target_path TEXT,
    trigger_source TEXT NOT NULL, -- manual | webhook | schedule
    status TEXT NOT NULL,         -- queued | running | done | failed
    scanned_dirs INTEGER NOT NULL DEFAULT 0,
    added_count INTEGER NOT NULL DEFAULT 0,
    updated_count INTEGER NOT NULL DEFAULT 0,
    deleted_count INTEGER NOT NULL DEFAULT 0,
    error_message TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER
);

CREATE INDEX IF NOT EXISTS idx_sync_jobs_created
    ON sync_jobs(created_at DESC);

CREATE TABLE IF NOT EXISTS save_tasks (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    share_url TEXT NOT NULL,
    pwd_id TEXT NOT NULL,
    passcode TEXT NOT NULL DEFAULT '',
    target_fid TEXT NOT NULL,
    target_path TEXT NOT NULL DEFAULT '/',
    library_id TEXT REFERENCES libraries(id) ON DELETE SET NULL,
    auto_sync INTEGER NOT NULL DEFAULT 1,
    enabled INTEGER NOT NULL DEFAULT 1,
    interval_secs INTEGER NOT NULL DEFAULT 3600,
    last_run_at INTEGER,
    last_status TEXT,
    last_message TEXT,
    last_saved_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bg_tasks (
    id TEXT PRIMARY KEY,
    task_type TEXT NOT NULL,       -- sync | scrape | save
    title TEXT NOT NULL,
    status TEXT NOT NULL,          -- queued | running | done | failed | cancelled
    trigger_source TEXT NOT NULL,  -- manual | webhook | schedule | auto
    progress_current INTEGER NOT NULL DEFAULT 0,
    progress_total INTEGER NOT NULL DEFAULT 0,
    current_step TEXT NOT NULL DEFAULT '',
    summary TEXT NOT NULL DEFAULT '',
    error_message TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER
);

CREATE INDEX IF NOT EXISTS idx_bg_tasks_created
    ON bg_tasks(created_at DESC);

CREATE TABLE IF NOT EXISTS task_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL REFERENCES bg_tasks(id) ON DELETE CASCADE,
    timestamp INTEGER NOT NULL,
    level TEXT NOT NULL,           -- info | warn | error
    message TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_task_logs_task
    ON task_logs(task_id, id);
