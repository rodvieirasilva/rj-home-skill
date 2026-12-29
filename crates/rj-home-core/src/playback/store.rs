use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::AppError;
use crate::playback::models::{is_playback_stale, PlaybackSnapshot, PlaybackState, Track};

const MIGRATION_0001: &str = include_str!("../../migrations/0001_init.sql");
const MIGRATION_0002: &str = include_str!("../../migrations/0002_playlists.sql");
const MIGRATION_0003: &str = include_str!("../../migrations/0003_search_audit.sql");
const MIGRATION_0004: &str = include_str!("../../migrations/0004_enqueued_and_last_error.sql");

const MIGRATIONS: &[(i64, &str, &str)] = &[
    (1, "0001_init", MIGRATION_0001),
    (2, "0002_playlists", MIGRATION_0002),
    (3, "0003_search_audit", MIGRATION_0003),
    (4, "0004_enqueued_and_last_error", MIGRATION_0004),
];

/// Default shared playback scope used by CLI / single-household playback when device scope isn't overridden.
pub const DEFAULT_SCOPE: &str = "default";

/// SQLite-backed persistence for playback state, queue, and history.
#[derive(Clone)]
pub struct PlaybackStore {
    conn: Arc<Mutex<Connection>>,
}

impl PlaybackStore {
    pub fn open(path: &Path) -> Result<Self, AppError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| AppError::storage(format!("create db dir: {e}")))?;
            }
        }
        let conn =
            Connection::open(path).map_err(|e| AppError::storage(format!("open sqlite: {e}")))?;
        Self::init_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self, AppError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| AppError::storage(format!("open in-memory sqlite: {e}")))?;
        Self::init_connection(conn)
    }

    fn init_connection(conn: Connection) -> Result<Self, AppError> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| AppError::storage(format!("set WAL: {e}")))?;
        conn.pragma_update(None, "busy_timeout", 5000)
            .map_err(|e| AppError::storage(format!("set busy_timeout: {e}")))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| AppError::storage(format!("set foreign_keys: {e}")))?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.run_migrations()?;
        Ok(store)
    }

    /// Execute a blocking SQLite operation off the Tokio async worker threads.
    pub async fn run_blocking<F, T>(&self, op: F) -> Result<T, AppError>
    where
        F: FnOnce(&Self) -> Result<T, AppError> + Send + 'static,
        T: Send + 'static,
    {
        let store = self.clone();
        tokio::task::spawn_blocking(move || op(&store))
            .await
            .map_err(|e| AppError::storage(format!("blocking storage task failed: {e}")))?
    }

    pub fn run_migrations(&self) -> Result<(), AppError> {
        let mut conn = self.lock()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at TEXT NOT NULL
            );",
        )
        .map_err(|e| AppError::storage(format!("ensure schema_migrations: {e}")))?;

        for &(version, name, sql) in MIGRATIONS {
            let applied: Option<i64> = conn
                .query_row(
                    "SELECT version FROM schema_migrations WHERE version = ?1",
                    params![version],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| AppError::storage(format!("check migration {name}: {e}")))?;

            if applied.is_some() {
                continue;
            }

            let tx = conn
                .transaction()
                .map_err(|e| AppError::storage(format!("begin migration {name}: {e}")))?;
            tx.execute_batch(sql)
                .map_err(|e| AppError::storage(format!("migration {name}: {e}")))?;
            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![version, name, Utc::now().to_rfc3339()],
            )
            .map_err(|e| AppError::storage(format!("record migration {name}: {e}")))?;
            tx.commit()
                .map_err(|e| AppError::storage(format!("commit migration {name}: {e}")))?;
        }
        Ok(())
    }

    pub fn health_check(&self) -> Result<(), AppError> {
        let conn = self.lock()?;
        let val: i64 = conn
            .query_row("SELECT 1", [], |row| row.get(0))
            .map_err(|e| AppError::storage(format!("sqlite healthcheck: {e}")))?;
        if val != 1 {
            return Err(AppError::storage("unexpected healthcheck result"));
        }
        Ok(())
    }

    pub fn get_state(&self, scope_id: &str) -> Result<PlaybackState, AppError> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT scope_id, current_video_id, current_title, current_artist,
                        current_duration_secs, current_thumbnail_url, current_token,
                        enqueued_video_id, enqueued_title, enqueued_artist,
                        enqueued_duration_secs, enqueued_thumbnail_url, enqueued_token,
                        offset_ms, is_playing, loop_enabled, shuffle_enabled,
                        consecutive_failures, last_error, last_error_at, updated_at
                 FROM playback_state WHERE scope_id = ?1",
                params![scope_id],
                |r| {
                    let current_track = read_opt_track(r, 1)?;
                    let enqueued_track = read_opt_track(r, 7)?;
                    Ok(PlaybackState {
                        scope_id: r.get(0)?,
                        current_track,
                        current_token: r.get(6)?,
                        enqueued_track,
                        enqueued_token: r.get(12)?,
                        offset_ms: u64::try_from(r.get::<_, i64>(13)?).unwrap_or(0),
                        is_playing: r.get::<_, i64>(14)? != 0,
                        loop_enabled: r.get::<_, i64>(15)? != 0,
                        shuffle_enabled: r.get::<_, i64>(16)? != 0,
                        consecutive_failures: u32::try_from(r.get::<_, i64>(17)?).unwrap_or(0),
                        last_error: r.get(18)?,
                        last_error_at: r.get(19)?,
                        updated_at: r.get(20)?,
                    })
                },
            )
            .optional()
            .map_err(|e| AppError::storage(format!("get_state: {e}")))?;

        let mut state = row.unwrap_or_else(|| PlaybackState::empty(scope_id));
        state.normalize_staleness(Utc::now());
        Ok(state)
    }

    pub fn save_state(&self, state: &PlaybackState) -> Result<(), AppError> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let (vid, title, artist, duration, thumb) = track_columns(state.current_track.as_ref());
        let (evid, etitle, eartist, eduration, ethumb) =
            track_columns(state.enqueued_track.as_ref());
        conn.execute(
            "INSERT INTO playback_state (
                scope_id, current_video_id, current_title, current_artist,
                current_duration_secs, current_thumbnail_url, current_token,
                enqueued_video_id, enqueued_title, enqueued_artist,
                enqueued_duration_secs, enqueued_thumbnail_url, enqueued_token,
                offset_ms, is_playing, loop_enabled, shuffle_enabled,
                consecutive_failures, last_error, last_error_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
             ON CONFLICT(scope_id) DO UPDATE SET
                current_video_id = excluded.current_video_id,
                current_title = excluded.current_title,
                current_artist = excluded.current_artist,
                current_duration_secs = excluded.current_duration_secs,
                current_thumbnail_url = excluded.current_thumbnail_url,
                current_token = excluded.current_token,
                enqueued_video_id = excluded.enqueued_video_id,
                enqueued_title = excluded.enqueued_title,
                enqueued_artist = excluded.enqueued_artist,
                enqueued_duration_secs = excluded.enqueued_duration_secs,
                enqueued_thumbnail_url = excluded.enqueued_thumbnail_url,
                enqueued_token = excluded.enqueued_token,
                offset_ms = excluded.offset_ms,
                is_playing = excluded.is_playing,
                loop_enabled = excluded.loop_enabled,
                shuffle_enabled = excluded.shuffle_enabled,
                consecutive_failures = excluded.consecutive_failures,
                last_error = excluded.last_error,
                last_error_at = excluded.last_error_at,
                updated_at = excluded.updated_at",
            params![
                state.scope_id,
                vid,
                title,
                artist,
                duration,
                thumb,
                state.current_token,
                evid,
                etitle,
                eartist,
                eduration,
                ethumb,
                state.enqueued_token,
                state.offset_ms as i64,
                i64::from(state.is_playing),
                i64::from(state.loop_enabled),
                i64::from(state.shuffle_enabled),
                i64::from(state.consecutive_failures),
                state.last_error,
                state.last_error_at,
                now,
            ],
        )
        .map_err(|e| AppError::storage(format!("save_state: {e}")))?;
        Ok(())
    }

    pub fn snapshot(
        &self,
        scope_id: &str,
        history_limit: usize,
    ) -> Result<PlaybackSnapshot, AppError> {
        Ok(PlaybackSnapshot {
            state: self.get_state(scope_id)?,
            queue: self.list_queue(scope_id)?,
            recent_history: self.list_history(scope_id, history_limit)?,
        })
    }

    /// List active real playback scopes ordered by most recently updated first.
    /// Excludes synthetic probe/benchmark scopes (`KEEPALIVE`, `BENCH`), expires stale `is_playing`
    /// flags, and filters out rotated Echo scopes older than 48 hours (while always keeping at
    /// least the most recently updated real scope).
    pub fn list_scopes(&self) -> Result<Vec<crate::playback::models::ScopeSummary>, AppError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT scope_id, current_title, current_artist, current_duration_secs,
                        offset_ms, is_playing, updated_at
                 FROM playback_state
                 WHERE scope_id NOT LIKE '%KEEPALIVE%'
                   AND scope_id NOT LIKE '%BENCH%'
                 ORDER BY updated_at DESC",
            )
            .map_err(|e| AppError::storage(format!("prepare list_scopes: {e}")))?;

        let now = Utc::now();
        let cutoff = now - Duration::hours(48);
        let raw_rows = stmt
            .query_map([], |r| {
                let duration_secs = r
                    .get::<_, Option<i64>>(3)?
                    .map(|v| u64::try_from(v).unwrap_or(0));
                let offset_ms = u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0);
                let persisted_playing = r.get::<_, i64>(5)? != 0;
                let updated_at: String = r.get(6)?;
                let is_playing = persisted_playing
                    && !is_playback_stale(
                        persisted_playing,
                        duration_secs,
                        offset_ms,
                        &updated_at,
                        now,
                    );
                Ok(crate::playback::models::ScopeSummary {
                    scope_id: r.get(0)?,
                    current_title: r.get(1)?,
                    current_artist: r.get(2)?,
                    is_playing,
                    updated_at,
                })
            })
            .map_err(|e| AppError::storage(format!("query list_scopes: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_scopes: {e}")))?;

        let mut filtered: Vec<_> = raw_rows
            .iter()
            .filter(|s| {
                s.scope_id == DEFAULT_SCOPE
                    || s.is_playing
                    || chrono::DateTime::parse_from_rfc3339(&s.updated_at)
                        .is_ok_and(|dt| dt.with_timezone(&Utc) >= cutoff)
            })
            .cloned()
            .collect();

        if !filtered.iter().any(|s| s.scope_id != DEFAULT_SCOPE) {
            if let Some(latest_real) = raw_rows.into_iter().find(|s| s.scope_id != DEFAULT_SCOPE) {
                filtered.insert(0, latest_real);
            }
        }
        Ok(filtered)
    }

    pub(crate) fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, AppError> {
        self.conn
            .lock()
            .map_err(|_| AppError::storage("database mutex poisoned"))
    }
}

fn read_opt_track(r: &rusqlite::Row<'_>, start_idx: usize) -> rusqlite::Result<Option<Track>> {
    let video_id: Option<String> = r.get(start_idx)?;
    Ok(video_id.map(|vid| Track {
        video_id: vid,
        title: r
            .get::<_, Option<String>>(start_idx + 1)
            .unwrap_or(None)
            .unwrap_or_default(),
        artist: r
            .get::<_, Option<String>>(start_idx + 2)
            .unwrap_or(None)
            .unwrap_or_default(),
        duration_secs: r
            .get::<_, Option<i64>>(start_idx + 3)
            .unwrap_or(None)
            .map(|v| u64::try_from(v).unwrap_or(0)),
        thumbnail_url: r.get(start_idx + 4).unwrap_or(None),
    }))
}

type TrackRow<'a> = (
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<i64>,
    Option<&'a str>,
);

fn track_columns(track: Option<&Track>) -> TrackRow<'_> {
    match track {
        Some(t) => (
            Some(t.video_id.as_str()),
            Some(t.title.as_str()),
            Some(t.artist.as_str()),
            t.duration_secs.map(|d| d as i64),
            t.thumbnail_url.as_deref(),
        ),
        None => (None, None, None, None, None),
    }
}
