CREATE TABLE IF NOT EXISTS search_audits (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    intent TEXT,
    scope_id TEXT NOT NULL,
    locale TEXT,
    search_lang TEXT,
    search_region TEXT,
    raw_query TEXT NOT NULL,
    normalized_query TEXT NOT NULL,
    outcome TEXT NOT NULL,
    chosen_video_id TEXT,
    chosen_title TEXT,
    chosen_artist TEXT,
    candidates_json TEXT NOT NULL DEFAULT '[]',
    error_message TEXT,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_search_audits_created
    ON search_audits (id DESC);
