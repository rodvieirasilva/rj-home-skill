use chrono::Utc;
use rand::seq::SliceRandom;
use rusqlite::{params, OptionalExtension};

use crate::error::AppError;
use crate::playback::models::{QueueItem, Track};
use crate::playback::store::PlaybackStore;

fn map_queue_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<QueueItem> {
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
}

impl PlaybackStore {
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
            .query_map(params![scope_id], map_queue_row)
            .map_err(|e| AppError::storage(format!("query list_queue: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_queue: {e}")))?;

        Ok(items)
    }

    pub fn pop_next(&self, scope_id: &str) -> Result<Option<QueueItem>, AppError> {
        self.pop_next_filtered(scope_id, None)
    }

    /// Pop the next queued track while skipping items added by a specific automated requester
    /// (such as `"autoplay"`), so `LaunchRequest` only auto-plays explicitly queued tracks.
    pub fn pop_next_excluding_requester(
        &self,
        scope_id: &str,
        excluded_requester: &str,
    ) -> Result<Option<QueueItem>, AppError> {
        self.pop_next_filtered(scope_id, Some(excluded_requester))
    }

    fn pop_next_filtered(
        &self,
        scope_id: &str,
        excluded_requester: Option<&str>,
    ) -> Result<Option<QueueItem>, AppError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::storage(format!("begin pop tx: {e}")))?;

        let item = match excluded_requester {
            Some(excluded) => tx
                .query_row(
                    "SELECT id, position, video_id, title, artist, duration_secs,
                            thumbnail_url, requested_by, created_at
                     FROM queue_items
                     WHERE scope_id = ?1 AND (requested_by IS NULL OR requested_by != ?2)
                     ORDER BY position ASC, id ASC
                     LIMIT 1",
                    params![scope_id, excluded],
                    map_queue_row,
                )
                .optional()
                .map_err(|e| AppError::storage(format!("pop_next select: {e}")))?,
            None => tx
                .query_row(
                    "SELECT id, position, video_id, title, artist, duration_secs,
                            thumbnail_url, requested_by, created_at
                     FROM queue_items
                     WHERE scope_id = ?1
                     ORDER BY position ASC, id ASC
                     LIMIT 1",
                    params![scope_id],
                    map_queue_row,
                )
                .optional()
                .map_err(|e| AppError::storage(format!("pop_next select: {e}")))?,
        };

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
}
