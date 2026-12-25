use chrono::Utc;
use rusqlite::params;

use crate::error::AppError;
use crate::playback::models::{AuditCandidate, SearchAuditEntry, SearchAuditInput};
use crate::playback::store::PlaybackStore;

const MAX_RETAINED_AUDITS: i64 = 500;

impl PlaybackStore {
    /// Persist a search/voice audit record and retain the most recent 500 entries.
    pub fn record_search_audit(&self, input: &SearchAuditInput) -> Result<i64, AppError> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let candidates_json =
            serde_json::to_string(&input.candidates).unwrap_or_else(|_| "[]".to_string());
        let (chosen_video_id, chosen_title, chosen_artist) = match &input.chosen_track {
            Some(t) => (
                Some(t.video_id.as_str()),
                Some(t.title.as_str()),
                Some(t.artist.as_str()),
            ),
            None => (None, None, None),
        };

        conn.execute(
            "INSERT INTO search_audits (
                source, intent, scope_id, locale, search_lang, search_region,
                raw_query, normalized_query, outcome,
                chosen_video_id, chosen_title, chosen_artist,
                candidates_json, error_message, duration_ms, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                input.source,
                input.intent,
                input.scope_id,
                input.locale,
                input.search_lang,
                input.search_region,
                input.raw_query,
                input.normalized_query,
                input.outcome,
                chosen_video_id,
                chosen_title,
                chosen_artist,
                candidates_json,
                input.error_message,
                input.duration_ms as i64,
                now,
            ],
        )
        .map_err(|e| AppError::storage(format!("insert search_audit: {e}")))?;

        let id = conn.last_insert_rowid();
        let _ = conn.execute(
            "DELETE FROM search_audits WHERE id <= ?1",
            params![id - MAX_RETAINED_AUDITS],
        );
        Ok(id)
    }

    /// List recent search/voice audit entries (newest first).
    pub fn list_search_audits(&self, limit: usize) -> Result<Vec<SearchAuditEntry>, AppError> {
        let conn = self.lock()?;
        let capped = i64::try_from(limit.clamp(1, 200)).unwrap_or(20);
        let mut stmt = conn
            .prepare(
                "SELECT id, source, intent, scope_id, locale, search_lang, search_region,
                        raw_query, normalized_query, outcome,
                        chosen_video_id, chosen_title, chosen_artist,
                        candidates_json, error_message, duration_ms, created_at
                 FROM search_audits
                 ORDER BY id DESC
                 LIMIT ?1",
            )
            .map_err(|e| AppError::storage(format!("prepare list_search_audits: {e}")))?;

        let rows = stmt
            .query_map(params![capped], |r| {
                let candidates_raw: String = r.get(13)?;
                let candidates: Vec<AuditCandidate> =
                    serde_json::from_str(&candidates_raw).unwrap_or_default();
                Ok(SearchAuditEntry {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    intent: r.get(2)?,
                    scope_id: r.get(3)?,
                    locale: r.get(4)?,
                    search_lang: r.get(5)?,
                    search_region: r.get(6)?,
                    raw_query: r.get(7)?,
                    normalized_query: r.get(8)?,
                    outcome: r.get(9)?,
                    chosen_video_id: r.get(10)?,
                    chosen_title: r.get(11)?,
                    chosen_artist: r.get(12)?,
                    candidates,
                    error_message: r.get(14)?,
                    duration_ms: u64::try_from(r.get::<_, i64>(15)?).unwrap_or(0),
                    created_at: r.get(16)?,
                })
            })
            .map_err(|e| AppError::storage(format!("query list_search_audits: {e}")))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::storage(format!("collect list_search_audits: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::models::Track;

    #[test]
    fn records_and_lists_search_audits_newest_first() {
        let store = PlaybackStore::open_in_memory().unwrap();
        let chosen = Track {
            video_id: "5NV6Rdv1a3I".into(),
            title: "Concerto de Natal 2024 | Osesp".into(),
            artist: "Osesp".into(),
            duration_secs: Some(4200),
            thumbnail_url: None,
        };

        let first_id = store
            .record_search_audit(&SearchAuditInput {
                source: "alexa".into(),
                intent: Some("PlayMusicIntent".into()),
                scope_id: "device:echo-1".into(),
                locale: Some("pt-BR".into()),
                search_lang: Some("pt".into()),
                search_region: Some("BR".into()),
                raw_query: "tocar concerto de natal osesp".into(),
                normalized_query: "concerto de natal osesp".into(),
                outcome: "played".into(),
                chosen_track: Some(chosen.clone()),
                candidates: vec![AuditCandidate::from(&chosen)],
                error_message: None,
                duration_ms: 2150,
            })
            .unwrap();

        let second_id = store
            .record_search_audit(&SearchAuditInput {
                source: "alexa".into(),
                intent: Some("PlayMusicIntent".into()),
                scope_id: "device:echo-1".into(),
                locale: Some("pt-BR".into()),
                search_lang: Some("pt".into()),
                search_region: Some("BR".into()),
                raw_query: "musica inexistente".into(),
                normalized_query: "musica inexistente".into(),
                outcome: "error".into(),
                chosen_track: None,
                candidates: vec![],
                error_message: Some("yt-dlp timed out".into()),
                duration_ms: 7001,
            })
            .unwrap();

        assert!(second_id > first_id);

        let audits = store.list_search_audits(10).unwrap();
        assert_eq!(audits.len(), 2);
        assert_eq!(audits[0].outcome, "error");
        assert_eq!(audits[0].error_message.as_deref(), Some("yt-dlp timed out"));
        assert_eq!(audits[1].raw_query, "tocar concerto de natal osesp");
        assert_eq!(audits[1].normalized_query, "concerto de natal osesp");
        assert_eq!(audits[1].chosen_video_id.as_deref(), Some("5NV6Rdv1a3I"));
        assert_eq!(audits[1].candidates.len(), 1);
    }
}
