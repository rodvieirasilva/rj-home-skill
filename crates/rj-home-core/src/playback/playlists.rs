use chrono::Utc;
use rand::seq::SliceRandom;
use rusqlite::{params, OptionalExtension};

use crate::error::AppError;
use crate::playback::models::{
    PlaylistDetail, PlaylistPlayMode, PlaylistSummary, PlaylistTrack, Track,
};
use crate::playback::store::PlaybackStore;

/// Normalize a playlist name for case-insensitive, whitespace-tolerant lookup.
pub fn normalize_playlist_name(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl PlaybackStore {
    pub fn list_playlists(&self) -> Result<Vec<PlaylistSummary>, AppError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT p.id, p.name, COUNT(pt.id) AS track_count, p.created_at, p.updated_at
                 FROM playlists p
                 LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id
                 GROUP BY p.id
                 ORDER BY p.name COLLATE NOCASE ASC",
            )
            .map_err(|e| AppError::storage(format!("prepare list_playlists: {e}")))?;

        let rows = stmt
            .query_map([], |r| {
                Ok(PlaylistSummary {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    track_count: usize::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                    created_at: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            })
            .map_err(|e| AppError::storage(format!("query list_playlists: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_playlists: {e}")))?;

        Ok(rows)
    }

    pub fn get_playlist(&self, name: &str) -> Result<Option<PlaylistDetail>, AppError> {
        let norm = normalize_playlist_name(name);
        if norm.is_empty() {
            return Err(AppError::validation("playlist name cannot be empty"));
        }
        let conn = self.lock()?;
        let header: Option<(i64, String, String, String)> = conn
            .query_row(
                "SELECT id, name, created_at, updated_at FROM playlists WHERE normalized_name = ?1",
                params![norm],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| AppError::storage(format!("get_playlist header: {e}")))?;

        let Some((id, display_name, created_at, updated_at)) = header else {
            return Ok(None);
        };

        let tracks = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, position, video_id, title, artist, duration_secs, thumbnail_url, added_at
                     FROM playlist_tracks
                     WHERE playlist_id = ?1
                     ORDER BY position ASC, id ASC",
                )
                .map_err(|e| AppError::storage(format!("prepare playlist_tracks: {e}")))?;
            let collected = stmt
                .query_map(params![id], |r| {
                    Ok(PlaylistTrack {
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
                        added_at: r.get(7)?,
                    })
                })
                .map_err(|e| AppError::storage(format!("query playlist_tracks: {e}")))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| AppError::storage(format!("collect playlist_tracks: {e}")))?;
            collected
        };

        Ok(Some(PlaylistDetail {
            summary: PlaylistSummary {
                id,
                name: display_name,
                track_count: tracks.len(),
                created_at,
                updated_at,
            },
            tracks,
        }))
    }

    /// Add one or more tracks to a named playlist, auto-creating the playlist if it doesn't exist.
    pub fn add_tracks_to_playlist(
        &self,
        name: &str,
        tracks: &[Track],
    ) -> Result<(PlaylistSummary, Vec<PlaylistTrack>), AppError> {
        let display_name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let norm = normalize_playlist_name(&display_name);
        if norm.is_empty() {
            return Err(AppError::validation("playlist name cannot be empty"));
        }

        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::storage(format!("begin playlist add tx: {e}")))?;

        let now = Utc::now().to_rfc3339();
        let existing: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT id, name, created_at FROM playlists WHERE normalized_name = ?1",
                params![norm],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| AppError::storage(format!("lookup playlist: {e}")))?;

        let (playlist_id, stored_name, created_at) = if let Some((id, stored, created)) = existing {
            tx.execute(
                "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
                params![now, id],
            )
            .map_err(|e| AppError::storage(format!("touch playlist: {e}")))?;
            (id, stored, created)
        } else {
            tx.execute(
                "INSERT INTO playlists (name, normalized_name, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![display_name, norm, now, now],
            )
            .map_err(|e| AppError::storage(format!("create playlist: {e}")))?;
            (tx.last_insert_rowid(), display_name, now.clone())
        };

        let max_pos: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(position), 0) FROM playlist_tracks WHERE playlist_id = ?1",
                params![playlist_id],
                |r| r.get(0),
            )
            .map_err(|e| AppError::storage(format!("max playlist pos: {e}")))?;

        let mut inserted = Vec::with_capacity(tracks.len());
        for (idx, track) in tracks.iter().enumerate() {
            let pos = max_pos + (idx as i64) + 1;
            tx.execute(
                "INSERT INTO playlist_tracks (
                    playlist_id, position, video_id, title, artist, duration_secs, thumbnail_url, added_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    playlist_id,
                    pos,
                    track.video_id,
                    track.title,
                    track.artist,
                    track.duration_secs.map(|d| d as i64),
                    track.thumbnail_url,
                    now,
                ],
            )
            .map_err(|e| AppError::storage(format!("insert playlist track: {e}")))?;
            inserted.push(PlaylistTrack {
                id: tx.last_insert_rowid(),
                position: pos,
                track: track.clone(),
                added_at: now.clone(),
            });
        }

        let total_tracks: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = ?1",
                params![playlist_id],
                |r| r.get(0),
            )
            .map_err(|e| AppError::storage(format!("count playlist tracks: {e}")))?;

        tx.commit()
            .map_err(|e| AppError::storage(format!("commit playlist add tx: {e}")))?;

        Ok((
            PlaylistSummary {
                id: playlist_id,
                name: stored_name,
                track_count: usize::try_from(total_tracks).unwrap_or(0),
                created_at,
                updated_at: now,
            },
            inserted,
        ))
    }

    pub fn remove_track_from_playlist(
        &self,
        name: &str,
        video_id: &str,
    ) -> Result<usize, AppError> {
        let norm = normalize_playlist_name(name);
        let conn = self.lock()?;
        let pid: Option<i64> = conn
            .query_row(
                "SELECT id FROM playlists WHERE normalized_name = ?1",
                params![norm],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| AppError::storage(format!("lookup playlist for remove: {e}")))?;

        let Some(playlist_id) = pid else {
            return Err(AppError::not_found(format!("playlist '{name}' not found")));
        };

        let deleted = conn
            .execute(
                "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND video_id = ?2",
                params![playlist_id, video_id],
            )
            .map_err(|e| AppError::storage(format!("remove playlist track: {e}")))?;

        let _ = conn.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![Utc::now().to_rfc3339(), playlist_id],
        );
        Ok(deleted)
    }

    pub fn delete_playlist(&self, name: &str) -> Result<bool, AppError> {
        let norm = normalize_playlist_name(name);
        let conn = self.lock()?;
        let deleted = conn
            .execute(
                "DELETE FROM playlists WHERE normalized_name = ?1",
                params![norm],
            )
            .map_err(|e| AppError::storage(format!("delete_playlist: {e}")))?;
        Ok(deleted > 0)
    }

    /// Return playlist tracks ordered sequentially or shuffled randomly.
    pub fn ordered_playlist_tracks(
        &self,
        name: &str,
        mode: PlaylistPlayMode,
    ) -> Result<(PlaylistSummary, Vec<Track>), AppError> {
        let detail = self
            .get_playlist(name)?
            .ok_or_else(|| AppError::not_found(format!("playlist '{name}' not found")))?;
        let mut tracks: Vec<Track> = detail.tracks.into_iter().map(|pt| pt.track).collect();
        if mode == PlaylistPlayMode::Random {
            tracks.shuffle(&mut rand::thread_rng());
        }
        Ok((detail.summary, tracks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str) -> Track {
        Track {
            video_id: id.to_string(),
            title: title.to_string(),
            artist: "The Cure".to_string(),
            duration_secs: Some(215),
            thumbnail_url: None,
        }
    }

    #[test]
    fn manages_named_playlists_and_sequential_vs_random_ordering() {
        let store = PlaybackStore::open_in_memory().unwrap();
        let t1 = track("mGgMZpGYiy8", "Friday I'm in Love");
        let t2 = track("5NV6Rdv1a3I", "Get Lucky");
        let t3 = track("fJ9rUzIMcZQ", "Bohemian Rhapsody");

        let (summary, added) = store
            .add_tracks_to_playlist("Friday", &[t1.clone(), t2.clone(), t3.clone()])
            .unwrap();
        assert_eq!(summary.name, "Friday");
        assert_eq!(summary.track_count, 3);
        assert_eq!(added.len(), 3);

        // Case-insensitive lookup works
        let detail = store.get_playlist("  friday  ").unwrap().unwrap();
        assert_eq!(detail.tracks.len(), 3);
        assert_eq!(detail.tracks[0].track.video_id, "mGgMZpGYiy8");

        let (_, seq) = store
            .ordered_playlist_tracks("FRIDAY", PlaylistPlayMode::Sequential)
            .unwrap();
        assert_eq!(
            seq.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(),
            vec!["mGgMZpGYiy8", "5NV6Rdv1a3I", "fJ9rUzIMcZQ"]
        );

        let (_, rnd) = store
            .ordered_playlist_tracks("friday", PlaylistPlayMode::Random)
            .unwrap();
        assert_eq!(rnd.len(), 3);

        assert_eq!(store.list_playlists().unwrap().len(), 1);
        assert_eq!(
            store
                .remove_track_from_playlist("Friday", "5NV6Rdv1a3I")
                .unwrap(),
            1
        );
        assert_eq!(
            store.get_playlist("Friday").unwrap().unwrap().tracks.len(),
            2
        );
        assert!(store.delete_playlist("friday").unwrap());
        assert_eq!(store.list_playlists().unwrap().len(), 0);
    }
}
