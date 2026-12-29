use tracing::warn;

use crate::alexa::{AlexaResponseEnvelope, LocalizedSpeech};
use crate::error::AppError;
use crate::modules::music::{render_playing, MusicModule, PreflightStatus};

impl MusicModule {
    pub(crate) async fn handle_launch(
        &self,
        scope_id: &str,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        if let Some(next_item) = self.pop_next_user_queued_for_scope(scope_id)? {
            let text = render_playing(speech, &next_item.track);
            return self
                .start_track_with_preflight(scope_id, &next_item.track, 0, text, speech)
                .await;
        }

        Ok(Self::elicit_play_music_response(
            speech.get("welcome"),
            speech.get("welcome_reprompt"),
        ))
    }

    pub(crate) async fn handle_play_music(
        &self,
        scope_id: &str,
        locale: Option<&str>,
        query: Option<String>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let Some(q) = query
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !is_prompt_trigger_phrase(s))
        else {
            return Ok(Self::elicit_play_music_response(
                speech.get("missing_query"),
                speech.get("welcome_reprompt"),
            ));
        };

        let limit = if q.starts_with("http://") || q.starts_with("https://") {
            15
        } else {
            3
        };
        let Ok(outcome) = self
            .search_with_audit("PlayMusicIntent", scope_id, locale, &q, limit, "played")
            .await
        else {
            return Ok(AlexaResponseEnvelope::speak(speech.get("error"), true));
        };

        let Some((first, rest)) = outcome.tracks.split_first() else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.render("not_found", &[("query", &q)]),
                true,
            ));
        };

        if outcome.is_playlist && !rest.is_empty() {
            let count_str = rest.len().to_string();
            let text = speech.render(
                "playing_playlist",
                &[("title", &first.title), ("count", &count_str)],
            );
            match self.preflight_track(&first.video_id).await {
                PreflightStatus::Failed {
                    reason,
                    is_bot_check,
                } => {
                    warn!(
                        scope_id,
                        video_id = %first.video_id,
                        is_bot_check,
                        reason = %reason,
                        "playlist first track failed preflight"
                    );
                    self.record_playback_error(scope_id, Some(first), &reason);
                    return Ok(Self::spoken_playback_error(speech, is_bot_check));
                }
                PreflightStatus::Ready | PreflightStatus::Pending => {
                    self.store.enqueue(scope_id, rest, Some("alexa"))?;
                    return self.start_track_response(scope_id, first, 0, text);
                }
            }
        }

        // Try top candidate (and up to 1 fallback candidate if the first fails with a track-specific error).
        let mut last_failure: Option<(String, bool)> = None;
        let mut chosen = None;
        for candidate in outcome.tracks.iter().take(2) {
            match self.preflight_track(&candidate.video_id).await {
                PreflightStatus::Ready | PreflightStatus::Pending => {
                    chosen = Some(candidate);
                    break;
                }
                PreflightStatus::Failed {
                    reason,
                    is_bot_check,
                } => {
                    warn!(
                        scope_id,
                        video_id = %candidate.video_id,
                        is_bot_check,
                        reason = %reason,
                        "candidate failed stream preflight"
                    );
                    last_failure = Some((reason, is_bot_check));
                    if is_bot_check {
                        break;
                    }
                }
            }
        }

        let Some(track) = chosen else {
            let (reason, is_bot_check) =
                last_failure.unwrap_or_else(|| ("stream preflight failed".to_string(), false));
            self.record_playback_error(scope_id, Some(first), &reason);
            return Ok(Self::spoken_playback_error(speech, is_bot_check));
        };

        let text = render_playing(speech, track);
        let response = self.start_track_response(scope_id, track, 0, text)?;
        self.spawn_autoplay_seed(scope_id, &track.video_id, locale);
        Ok(response)
    }

    pub(crate) async fn handle_queue_music(
        &self,
        scope_id: &str,
        locale: Option<&str>,
        query: Option<String>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let Some(q) = query.filter(|s| !s.trim().is_empty()) else {
            return Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("missing_query"),
                speech.get("welcome_reprompt"),
            ));
        };

        let limit = if q.starts_with("http://") || q.starts_with("https://") {
            15
        } else {
            1
        };
        let Ok(outcome) = self
            .search_with_audit("QueueMusicIntent", scope_id, locale, &q, limit, "queued")
            .await
        else {
            return Ok(AlexaResponseEnvelope::speak(speech.get("error"), true));
        };
        if outcome.tracks.is_empty() {
            return Ok(AlexaResponseEnvelope::speak(
                speech.render("not_found", &[("query", &q)]),
                true,
            ));
        }

        if outcome.is_playlist {
            self.store
                .enqueue(scope_id, &outcome.tracks, Some("alexa"))?;
            let count_str = outcome.tracks.len().to_string();
            return Ok(AlexaResponseEnvelope::speak(
                speech.render("queued_playlist", &[("count", &count_str)]),
                true,
            ));
        }

        let track = &outcome.tracks[0];
        self.store
            .enqueue(scope_id, std::slice::from_ref(track), Some("alexa"))?;
        self.prefetch_track(track.video_id.clone());
        Ok(AlexaResponseEnvelope::speak(
            speech.render("queued", &[("title", &track.title)]),
            true,
        ))
    }

    pub(crate) async fn handle_play_queue(
        &self,
        scope_id: &str,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let Some(next) = self.pop_next_for_scope(scope_id)? else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("queue_empty"),
                true,
            ));
        };
        let text = render_playing(speech, &next.track);
        self.start_track_with_preflight(scope_id, &next.track, 0, text, speech)
            .await
    }

    pub(crate) fn handle_whats_playing(
        &self,
        scope_id: &str,
        offset_from_ctx: Option<u64>,
        locale: Option<&str>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let mut state = self.store.get_state(scope_id)?;
        if let Some(off) = offset_from_ctx {
            if off != state.offset_ms {
                state.offset_ms = off;
                let _ = self.store.save_state(&state);
            }
        }
        let Some(track) = state.current_track else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("nothing_playing"),
                true,
            ));
        };
        if !state.is_playing && state.last_error.is_some() {
            return Ok(AlexaResponseEnvelope::speak(
                speech.render("whats_playing_failed", &[("title", &track.title)]),
                true,
            ));
        }
        let queue_len = self.queue_count_for_scope(scope_id)?;
        let text = if queue_len > 0 {
            let count_str = queue_len.to_string();
            speech.render(
                "whats_playing_with_queue",
                &[
                    ("title", &track.title),
                    ("artist", &track.artist),
                    ("count", &count_str),
                ],
            )
        } else if state.offset_ms >= 5_000 {
            let is_pt = locale.is_some_and(|l| l.to_ascii_lowercase().starts_with("pt"));
            let pos = crate::modules::music::seek::format_duration_speech(state.offset_ms, is_pt);
            speech.render(
                "whats_playing_with_pos",
                &[
                    ("title", &track.title),
                    ("artist", &track.artist),
                    ("position", &pos),
                ],
            )
        } else {
            speech.render(
                "whats_playing",
                &[("title", &track.title), ("artist", &track.artist)],
            )
        };
        Ok(AlexaResponseEnvelope::speak(text, true))
    }
}

/// Generic "ask me which song" phrases that Alexa's greedy `AMAZON.SearchQuery` NLU may
/// capture as a slot value instead of leaving `query` empty. Treat them as an empty query
/// so the skill always prompts `"Qual música?"` / `"What song?"` rather than searching YouTube.
fn is_prompt_trigger_phrase(raw: &str) -> bool {
    let normalized = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "escolher música"
            | "escolher musica"
            | "escolher uma música"
            | "escolher uma musica"
            | "trocar música"
            | "trocar musica"
            | "trocar de música"
            | "trocar de musica"
            | "mudar música"
            | "mudar musica"
            | "mudar de música"
            | "mudar de musica"
            | "outra música"
            | "outra musica"
            | "nova música"
            | "nova musica"
            | "tocar música"
            | "tocar musica"
            | "tocar uma música"
            | "tocar uma musica"
            | "ouvir música"
            | "ouvir musica"
            | "pedir música"
            | "pedir musica"
            | "colocar música"
            | "colocar musica"
            | "reiniciar"
            | "recomeçar"
            | "recomecar"
            | "começar de novo"
            | "comecar de novo"
            | "pick a song"
            | "play a song"
            | "play music"
            | "choose a song"
            | "change song"
            | "change the song"
            | "switch song"
            | "another song"
            | "new song"
            | "restart"
            | "start over"
    )
}
