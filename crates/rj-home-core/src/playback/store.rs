use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use rand::seq::SliceRandom;
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::AppError;
use crate::playback::models::{HistoryEntry, PlaybackSnapshot, PlaybackState, QueueItem, Track};

const MIGRATION_0001: &str = include_str!("../../migrations/0001_init.sql");
const MIGRATION_0002: &str = include_str!("../../migrations/0002_playlists.sql");
const MIGRATION_0003: &str = include_str!("../../migrations/0003_search_audit.sql");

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

    pub fn run_migrations(&self) -> Result<(), AppError> {
        let conn = self.lock()?;
        conn.execute_batch(MIGRATION_0001)
            .map_err(|e| AppError::storage(format!("migration 0001: {e}")))?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            params![1_i64, "0001_init", Utc::now().to_rfc3339()],
        )
        .map_err(|e| AppError::storage(format!("record migration 0001: {e}")))?;

        conn.execute_batch(MIGRATION_0002)
            .map_err(|e| AppError::storage(format!("migration 0002: {e}")))?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            params![2_i64, "0002_playlists", Utc::now().to_rfc3339()],
        )
        .map_err(|e| AppError::storage(format!("record migration 0002: {e}")))?;

        conn.execute_batch(MIGRATION_0003)
            .map_err(|e| AppError::storage(format!("migration 0003: {e}")))?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            params![3_i64, "0003_search_audit", Utc::now().to_rfc3339()],
        )
        .map_err(|e| AppError::storage(format!("record migration 0003: {e}")))?;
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
                        offset_ms, is_playing, loop_enabled, shuffle_enabled,
                        consecutive_failures, updated_at
                 FROM playback_state WHERE scope_id = ?1",
                params![scope_id],
                |r| {
                    let video_id: Option<String> = r.get(1)?;
                    let current_track = video_id.map(|vid| Track {
                        video_id: vid,
                        title: r
                            .get::<_, Option<String>>(2)
                            .unwrap_or(None)
                            .unwrap_or_default(),
                        artist: r
                            .get::<_, Option<String>>(3)
                            .unwrap_or(None)
                            .unwrap_or_default(),
                        duration_secs: r
                            .get::<_, Option<i64>>(4)
                            .unwrap_or(None)
                            .map(|v| u64::try_from(v).unwrap_or(0)),
                        thumbnail_url: r.get(5).unwrap_or(None),
                    });
                    Ok(PlaybackState {
                        scope_id: r.get(0)?,
                        current_track,
                        current_token: r.get(6)?,
                        offset_ms: u64::try_from(r.get::<_, i64>(7)?).unwrap_or(0),
                        is_playing: r.get::<_, i64>(8)? != 0,
                        loop_enabled: r.get::<_, i64>(9)? != 0,
                        shuffle_enabled: r.get::<_, i64>(10)? != 0,
                        consecutive_failures: u32::try_from(r.get::<_, i64>(11)?).unwrap_or(0),
                        updated_at: r.get(12)?,
                    })
                },
            )
            .optional()
            .map_err(|e| AppError::storage(format!("get_state: {e}")))?;

        Ok(row.unwrap_or_else(|| PlaybackState::empty(scope_id)))
    }

    pub fn save_state(&self, state: &PlaybackState) -> Result<(), AppError> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let (vid, title, artist, duration, thumb) = match &state.current_track {
            Some(t) => (
                Some(t.video_id.as_str()),
                Some(t.title.as_str()),
                Some(t.artist.as_str()),
                t.duration_secs.map(|d| d as i64),
                t.thumbnail_url.as_deref(),
            ),
            None => (None, None, None, None, None),
        };
        conn.execute(
            "INSERT INTO playback_state (
                scope_id, current_video_id, current_title, current_artist,
                current_duration_secs, current_thumbnail_url, current_token,
                offset_ms, is_playing, loop_enabled, shuffle_enabled,
                consecutive_failures, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(scope_id) DO UPDATE SET
                current_video_id = excluded.current_video_id,
                current_title = excluded.current_title,
                current_artist = excluded.current_artist,
                current_duration_secs = excluded.current_duration_secs,
                current_thumbnail_url = excluded.current_thumbnail_url,
                current_token = excluded.current_token,
                offset_ms = excluded.offset_ms,
                is_playing = excluded.is_playing,
                loop_enabled = excluded.loop_enabled,
                shuffle_enabled = excluded.shuffle_enabled,
                consecutive_failures = excluded.consecutive_failures,
                updated_at = excluded.updated_at",
            params![
                state.scope_id,
                vid,
                title,
                artist,
                duration,
                thumb,
                state.current_token,
                state.offset_ms as i64,
                i64::from(state.is_playing),
                i64::from(state.loop_enabled),
                i64::from(state.shuffle_enabled),
                i64::from(state.consecutive_failures),
                now,
            ],
        )
        .map_err(|e| AppError::storage(format!("save_state: {e}")))?;
        Ok(())
    }

    pub fn enqueue(
        &self,
        scope_id: &str,
        tracks: &[Track],
        requested_by: Option<&str>,
    ) -> Result<Vec<QueueItem>, AppError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::storage(format!("begin tx: {e}")))?;

        let max_pos: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(position), 0) FROM queue_items WHERE scope_id = ?1",
                params![scope_id],
                |r| r.get(0),
            )
            .map_err(|e| AppError::storage(format!("max queue pos: {e}")))?;

        let now = Utc::now().to_rfc3339();
        let mut inserted = Vec::with_capacity(tracks.len());
        for (idx, track) in tracks.iter().enumerate() {
            let pos = max_pos + (idx as i64) + 1;
            tx.execute(
                "INSERT INTO queue_items (
                    scope_id, position, video_id, title, artist, duration_secs,
                    thumbnail_url, requested_by, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    scope_id,
                    pos,
                    track.video_id,
                    track.title,
                    track.artist,
                    track.duration_secs.map(|d| d as i64),
                    track.thumbnail_url,
                    requested_by,
                    now,
                ],
            )
            .map_err(|e| AppError::storage(format!("insert queue item: {e}")))?;
            let id = tx.last_insert_rowid();
            inserted.push(QueueItem {
                id,
                position: pos,
                track: track.clone(),
                requested_by: requested_by.map(ToOwned::to_owned),
                created_at: now.clone(),
            });
        }

        tx.commit()
            .map_err(|e| AppError::storage(format!("commit enqueue tx: {e}")))?;
        Ok(inserted)
    }

    pub fn enqueue_front(
        &self,
        scope_id: &str,
        track: &Track,
        requested_by: Option<&str>,
    ) -> Result<QueueItem, AppError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::storage(format!("begin tx: {e}")))?;

        let min_pos: i64 = tx
            .query_row(
                "SELECT COALESCE(MIN(position), 1) FROM queue_items WHERE scope_id = ?1",
                params![scope_id],
                |r| r.get(0),
            )
            .map_err(|e| AppError::storage(format!("min queue pos: {e}")))?;
        let pos = min_pos - 1;
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT INTO queue_items (
                scope_id, position, video_id, title, artist, duration_secs,
                thumbnail_url, requested_by, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                scope_id,
                pos,
                track.video_id,
                track.title,
                track.artist,
                track.duration_secs.map(|d| d as i64),
                track.thumbnail_url,
                requested_by,
                now,
            ],
        )
        .map_err(|e| AppError::storage(format!("insert queue front: {e}")))?;
        let id = tx.last_insert_rowid();
        tx.commit()
            .map_err(|e| AppError::storage(format!("commit queue front: {e}")))?;
        Ok(QueueItem {
            id,
            position: pos,
            track: track.clone(),
            requested_by: requested_by.map(ToOwned::to_owned),
            created_at: now,
        })
    }

    pub fn list_queue(&self, scope_id: &str) -> Result<Vec<QueueItem>, AppError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, position, video_id, title, artist, duration_secs,
                        thumbnail_url, requested_by, created_at
                 FROM queue_items
                 WHERE scope_id = ?1
                 ORDER BY position ASC, id ASC",
            )
            .map_err(|e| AppError::storage(format!("prepare list_queue: {e}")))?;

        let items = stmt
            .query_map(params![scope_id], |r| {
                Ok(QueueItem {
                    id: r.get(0)?,
                    position: r.get(1)?,
                    track: Track {
                        video_id: r.get(2)?,
                        title: r.get(3)?,
                        artist: r.get(4)?,
                        duration_secs: r
                            .get::<_, Option<i64>>(5)?
                            .map(|v| u64::try_from(v).unwrap_or(0)),
                        thumbnail_url: r.get(6)?,
                    },
                    requested_by: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })
            .map_err(|e| AppError::storage(format!("query list_queue: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_queue: {e}")))?;

        Ok(items)
    }

    pub fn pop_next(&self, scope_id: &str) -> Result<Option<QueueItem>, AppError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::storage(format!("begin pop tx: {e}")))?;

        let item = tx
            .query_row(
                "SELECT id, position, video_id, title, artist, duration_secs,
                        thumbnail_url, requested_by, created_at
                 FROM queue_items
                 WHERE scope_id = ?1
                 ORDER BY position ASC, id ASC
                 LIMIT 1",
                params![scope_id],
                |r| {
                    Ok(QueueItem {
                        id: r.get(0)?,
                        position: r.get(1)?,
                        track: Track {
                            video_id: r.get(2)?,
                            title: r.get(3)?,
                            artist: r.get(4)?,
                            duration_secs: r
                                .get::<_, Option<i64>>(5)?
                                .map(|v| u64::try_from(v).unwrap_or(0)),
                            thumbnail_url: r.get(6)?,
                        },
                        requested_by: r.get(7)?,
                        created_at: r.get(8)?,
                    })
                },
            )
            .optional()
            .map_err(|e| AppError::storage(format!("pop_next select: {e}")))?;

        if let Some(ref found) = item {
            tx.execute("DELETE FROM queue_items WHERE id = ?1", params![found.id])
                .map_err(|e| AppError::storage(format!("pop_next delete: {e}")))?;
        }
        tx.commit()
            .map_err(|e| AppError::storage(format!("pop_next commit: {e}")))?;
        Ok(item)
    }

    pub fn clear_queue(&self, scope_id: &str) -> Result<usize, AppError> {
        let conn = self.lock()?;
        let deleted = conn
            .execute(
                "DELETE FROM queue_items WHERE scope_id = ?1",
                params![scope_id],
            )
            .map_err(|e| AppError::storage(format!("clear_queue: {e}")))?;
        Ok(deleted)
    }

    pub fn clear_queue_by_requester(
        &self,
        scope_id: &str,
        requested_by: &str,
    ) -> Result<usize, AppError> {
        let conn = self.lock()?;
        let deleted = conn
            .execute(
                "DELETE FROM queue_items WHERE scope_id = ?1 AND requested_by = ?2",
                params![scope_id, requested_by],
            )
            .map_err(|e| AppError::storage(format!("clear_queue_by_requester: {e}")))?;
        Ok(deleted)
    }

    pub fn shuffle_queue(&self, scope_id: &str) -> Result<usize, AppError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::storage(format!("shuffle begin tx: {e}")))?;
        let mut ids: Vec<i64> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id FROM queue_items WHERE scope_id = ?1 ORDER BY position ASC, id ASC",
                )
                .map_err(|e| AppError::storage(format!("shuffle select: {e}")))?;
            let rows = stmt
                .query_map(params![scope_id], |r| r.get(0))
                .map_err(|e| AppError::storage(format!("shuffle query: {e}")))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| AppError::storage(format!("shuffle collect: {e}")))?;
            rows
        };
        let count = ids.len();
        ids.shuffle(&mut rand::thread_rng());
        for (idx, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE queue_items SET position = ?1 WHERE id = ?2",
                params![(idx as i64) + 1, id],
            )
            .map_err(|e| AppError::storage(format!("shuffle update: {e}")))?;
        }
        tx.commit()
            .map_err(|e| AppError::storage(format!("shuffle commit: {e}")))?;
        Ok(count)
    }

    pub fn record_history(&self, scope_id: &str, track: &Track) -> Result<(), AppError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO playback_history (
                scope_id, video_id, title, artist, duration_secs, thumbnail_url, played_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                scope_id,
                track.video_id,
                track.title,
                track.artist,
                track.duration_secs.map(|d| d as i64),
                track.thumbnail_url,
                Utc::now().to_rfc3339(),
            ],
        )
        .map_err(|e| AppError::storage(format!("record_history: {e}")))?;
        Ok(())
    }

    pub fn list_history(
        &self,
        scope_id: &str,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, AppError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, video_id, title, artist, duration_secs, thumbnail_url, played_at
                 FROM playback_history
                 WHERE scope_id = ?1
                 ORDER BY id DESC
                 LIMIT ?2",
            )
            .map_err(|e| AppError::storage(format!("prepare list_history: {e}")))?;

        let entries = stmt
            .query_map(params![scope_id, limit as i64], |r| {
                Ok(HistoryEntry {
                    id: r.get(0)?,
                    track: Track {
                        video_id: r.get(1)?,
                        title: r.get(2)?,
                        artist: r.get(3)?,
                        duration_secs: r
                            .get::<_, Option<i64>>(4)?
                            .map(|v| u64::try_from(v).unwrap_or(0)),
                        thumbnail_url: r.get(5)?,
                    },
                    played_at: r.get(6)?,
                })
            })
            .map_err(|e| AppError::storage(format!("query list_history: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_history: {e}")))?;
        Ok(entries)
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

    pub(crate) fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, AppError> {
        self.conn
            .lock()
            .map_err(|_| AppError::storage("database mutex poisoned"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: &str, title: &str) -> Track {
        Track {
            video_id: id.to_string(),
            title: title.to_string(),
            artist: "Artist".to_string(),
            duration_secs: Some(210),
            thumbnail_url: None,
        }
    }

    #[test]
    fn persists_state_queue_and_history() {
        let store = PlaybackStore::open_in_memory().unwrap();
        store.health_check().unwrap();

        let t1 = sample_track("5NV6Rdv1a3I", "Get Lucky");
        let t2 = sample_track("fJ9rUzIMcZQ", "Bohemian Rhapsody");

        let mut state = store.get_state(DEFAULT_SCOPE).unwrap();
        state.current_track = Some(t1.clone());
        state.offset_ms = 42_000;
        state.is_playing = true;
        store.save_state(&state).unwrap();

        let reloaded = store.get_state(DEFAULT_SCOPE).unwrap();
        assert_eq!(
            reloaded.current_track.as_ref().unwrap().video_id,
            "5NV6Rdv1a3I"
        );
        assert_eq!(reloaded.offset_ms, 42_000);
        assert!(reloaded.is_playing);

        store
            .enqueue(DEFAULT_SCOPE, &[t1.clone(), t2.clone()], Some("cli"))
            .unwrap();
        assert_eq!(store.list_queue(DEFAULT_SCOPE).unwrap().len(), 2);

        let first = store.pop_next(DEFAULT_SCOPE).unwrap().unwrap();
        assert_eq!(first.track.video_id, "5NV6Rdv1a3I");
        assert_eq!(store.list_queue(DEFAULT_SCOPE).unwrap().len(), 1);

        store.record_history(DEFAULT_SCOPE, &t1).unwrap();
        let snap = store.snapshot(DEFAULT_SCOPE, 10).unwrap();
        assert_eq!(snap.recent_history.len(), 1);
        assert_eq!(snap.queue.len(), 1);

        assert_eq!(store.clear_queue(DEFAULT_SCOPE).unwrap(), 1);
        assert_eq!(store.list_queue(DEFAULT_SCOPE).unwrap().len(), 0);
    }
}
