use std::time::Instant;

use tracing::info;

use crate::error::AppError;
use crate::modules::music::MusicModule;
use crate::playback::{AuditCandidate, SearchAuditInput};
use crate::youtube::{normalize_voice_query, SearchOptions, SearchOutcome};

impl MusicModule {
    pub(crate) async fn search_with_audit(
        &self,
        intent: &str,
        scope_id: &str,
        locale: Option<&str>,
        raw_query: &str,
        limit: usize,
        success_outcome: &str,
    ) -> Result<SearchOutcome, AppError> {
        let options = SearchOptions::from_locale(
            locale,
            &self.default_search.lang,
            &self.default_search.region,
            self.default_search.candidate_count,
        );
        let normalized = normalize_voice_query(raw_query);
        let started = Instant::now();
        let result = self
            .youtube
            .search_with_options(raw_query, limit, &options)
            .await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        match &result {
            Ok(outcome) => {
                let chosen = outcome.tracks.first().cloned();
                let candidates: Vec<AuditCandidate> = outcome
                    .tracks
                    .iter()
                    .take(5)
                    .map(AuditCandidate::from)
                    .collect();
                let audit_outcome = if chosen.is_some() {
                    success_outcome
                } else {
                    "not_found"
                };

                info!(
                    intent,
                    locale = %options.locale,
                    search_lang = %options.lang,
                    search_region = %options.region,
                    raw_query,
                    normalized_query = %normalized,
                    outcome = audit_outcome,
                    candidate_count = outcome.tracks.len(),
                    chosen_video_id = chosen.as_ref().map(|t| t.video_id.as_str()),
                    chosen_title = chosen.as_ref().map(|t| t.title.as_str()),
                    chosen_artist = chosen.as_ref().map(|t| t.artist.as_str()),
                    duration_ms,
                    "processed Alexa YouTube search"
                );

                let _ = self.store.record_search_audit(&SearchAuditInput {
                    source: "alexa".to_string(),
                    intent: Some(intent.to_string()),
                    scope_id: scope_id.to_string(),
                    locale: Some(options.locale),
                    search_lang: Some(options.lang),
                    search_region: Some(options.region),
                    raw_query: raw_query.to_string(),
                    normalized_query: normalized,
                    outcome: audit_outcome.to_string(),
                    chosen_track: chosen,
                    candidates,
                    error_message: None,
                    duration_ms,
                });
            }
            Err(err) => {
                crate::log_exception!(
                    warn,
                    err,
                    intent,
                    locale = %options.locale,
                    search_lang = %options.lang,
                    search_region = %options.region,
                    raw_query,
                    normalized_query = %normalized,
                    duration_ms,
                    "YouTube search failed"
                );

                let _ = self.store.record_search_audit(&SearchAuditInput {
                    source: "alexa".to_string(),
                    intent: Some(intent.to_string()),
                    scope_id: scope_id.to_string(),
                    locale: Some(options.locale),
                    search_lang: Some(options.lang),
                    search_region: Some(options.region),
                    raw_query: raw_query.to_string(),
                    normalized_query: normalized,
                    outcome: "error".to_string(),
                    chosen_track: None,
                    candidates: vec![],
                    error_message: Some(err.to_string()),
                    duration_ms,
                });
            }
        }

        result
    }
}
