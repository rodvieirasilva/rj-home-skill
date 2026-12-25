-- 0002_playlists.sql: Named user playlists with ordered tracks.
CREATE TABLE IF NOT EXISTS playlists (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    normalized_name TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS playlist_tracks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    video_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    duration_secs INTEGER,
    thumbnail_url TEXT,
    added_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_playlist_tracks_playlist_pos
    ON playlist_tracks (playlist_id, position, id);
