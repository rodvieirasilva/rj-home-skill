use chrono::Utc;
use rusqlite::params;

use crate::error::AppError;
use crate::playback::models::{HistoryEntry, Track};
use crate::playback::store::PlaybackStore;

const MAX_HISTORY_PER_SCOPE: i64 = 500;

impl PlaybackStore {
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

        let _ = conn.execute(
            "DELETE FROM playback_history
             WHERE scope_id = ?1
               AND id NOT IN (
                   SELECT id FROM playback_history
                   WHERE scope_id = ?1
                   ORDER BY id DESC
                   LIMIT ?2
               )",
            params![scope_id, MAX_HISTORY_PER_SCOPE],
        );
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
            .query_map(params![scope_id, limit as i64], map_history_row)
            .map_err(|e| AppError::storage(format!("query list_history: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_history: {e}")))?;
        Ok(entries)
    }

    /// List recent plays across all real scopes (excluding synthetic `KEEPALIVE`/`BENCH` scopes).
    pub fn list_history_all(&self, limit: usize) -> Result<Vec<HistoryEntry>, AppError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, video_id, title, artist, duration_secs, thumbnail_url, played_at
                 FROM playback_history
                 WHERE scope_id NOT LIKE '%KEEPALIVE%'
                   AND scope_id NOT LIKE '%BENCH%'
                 ORDER BY id DESC
                 LIMIT ?1",
            )
            .map_err(|e| AppError::storage(format!("prepare list_history_all: {e}")))?;

        let entries = stmt
            .query_map(params![limit as i64], map_history_row)
            .map_err(|e| AppError::storage(format!("query list_history_all: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_history_all: {e}")))?;
        Ok(entries)
    }
}

fn map_history_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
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
}

#[cfg(test)]
mod tests {
    use crate::playback::store::DEFAULT_SCOPE;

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

        store
            .enqueue(DEFAULT_SCOPE, std::slice::from_ref(&t1), Some("autoplay"))
            .unwrap();
        assert!(store
            .pop_next_excluding_requester(DEFAULT_SCOPE, "autoplay")
            .unwrap()
            .is_none());
        assert_eq!(store.list_queue(DEFAULT_SCOPE).unwrap().len(), 1);

        store
            .enqueue(DEFAULT_SCOPE, std::slice::from_ref(&t2), Some("cli"))
            .unwrap();
        let user_item = store
            .pop_next_excluding_requester(DEFAULT_SCOPE, "autoplay")
            .unwrap()
            .expect("user-queued track should be popped");
        assert_eq!(user_item.track.video_id, "fJ9rUzIMcZQ");
        assert_eq!(store.list_queue(DEFAULT_SCOPE).unwrap().len(), 1);
    }

    #[test]
    fn expires_stale_playing_and_filters_scopes_and_global_history() {
        use crate::playback::models::is_playback_stale;
        use chrono::Duration;

        let now = Utc::now();
        let active_ts = (now - Duration::seconds(60)).to_rfc3339();
        let expired_ts = (now - Duration::seconds(400)).to_rfc3339();
        assert!(!is_playback_stale(true, Some(240), 0, &active_ts, now));
        assert!(is_playback_stale(true, Some(240), 0, &expired_ts, now));
        assert!(!is_playback_stale(false, Some(240), 0, &expired_ts, now));
        assert!(is_playback_stale(
            true,
            None,
            0,
            &(now - Duration::hours(4)).to_rfc3339(),
            now
        ));

        let store = PlaybackStore::open_in_memory().unwrap();
        let t1 = sample_track("5NV6Rdv1a3I", "Get Lucky");
        let t2 = sample_track("fJ9rUzIMcZQ", "Bohemian Rhapsody");
        store.record_history("device:echo-old", &t1).unwrap();
        store.record_history("device:echo-new", &t2).unwrap();
        store.record_history("device:KEEPALIVE", &t1).unwrap();
        store.record_history("device:BENCH", &t1).unwrap();

        let all = store.list_history_all(10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].track.video_id, "fJ9rUzIMcZQ");
        assert_eq!(all[1].track.video_id, "5NV6Rdv1a3I");

        let mut keepalive_state = store.get_state("device:KEEPALIVE").unwrap();
        keepalive_state.current_track = Some(t1.clone());
        store.save_state(&keepalive_state).unwrap();
        let mut real_state = store.get_state("device:echo-new").unwrap();
        real_state.current_track = Some(t2);
        real_state.is_playing = true;
        store.save_state(&real_state).unwrap();

        let scopes = store.list_scopes().unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].scope_id, "device:echo-new");
        assert!(scopes[0].is_playing);
    }
}
