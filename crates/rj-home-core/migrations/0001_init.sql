-- 0001_init.sql: Initial schema for rj-home-skill playback state, queue, and history.
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS playback_state (
    scope_id TEXT PRIMARY KEY,
    current_video_id TEXT,
    current_title TEXT,
    current_artist TEXT,
    current_duration_secs INTEGER,
    current_thumbnail_url TEXT,
    current_token TEXT,
    offset_ms INTEGER NOT NULL DEFAULT 0,
    is_playing INTEGER NOT NULL DEFAULT 0,
    loop_enabled INTEGER NOT NULL DEFAULT 0,
    shuffle_enabled INTEGER NOT NULL DEFAULT 0,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS queue_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    video_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    duration_secs INTEGER,
    thumbnail_url TEXT,
    requested_by TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_queue_items_scope_pos
    ON queue_items (scope_id, position, id);

CREATE TABLE IF NOT EXISTS playback_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope_id TEXT NOT NULL,
    video_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    duration_secs INTEGER,
    thumbnail_url TEXT,
    played_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_playback_history_scope_played
    ON playback_history (scope_id, id DESC);
