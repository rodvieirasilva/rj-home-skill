use chrono::Utc;
use tracing::{info, warn};

use crate::alexa::{AlexaDirective, AlexaRequestEnvelope, AlexaResponseEnvelope, PlayBehavior};
use crate::error::AppError;
use crate::modules::music::autoplay::fetch_deduped_autoplay;
use crate::modules::music::MusicModule;
use crate::youtube::SearchOptions;

impl MusicModule {
    pub(crate) async fn handle_audio_event(
        &self,
        scope_id: &str,
        envelope: &AlexaRequestEnvelope,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let event_type = envelope.request.request_type.as_str();
        let req_offset = envelope.request.offset_in_milliseconds.or_else(|| {
            envelope
                .context
                .as_ref()
                .and_then(|c| c.audio_player.as_ref())
                .and_then(|a| a.offset_in_milliseconds)
        });
        let req_token = envelope.request.token.clone().or_else(|| {
            envelope
                .context
                .as_ref()
                .and_then(|c| c.audio_player.as_ref())
                .and_then(|a| a.token.clone())
        });

        match event_type {
            "AudioPlayer.PlaybackStarted" => {
                let mut state = self.store.get_state(scope_id)?;
                // Promote previously enqueued track when Alexa actually transitions to it.
                let promoted = req_token.as_deref().is_some_and(|tok| {
                    state.enqueued_token.as_deref() == Some(tok)
                        || (state.enqueued_track.is_some()
                            && state.current_token.as_deref() != Some(tok))
                });
                if promoted {
                    if let Some(next_track) = state.enqueued_track.take() {
                        if let Some(prev) = state.current_track.take() {
                            if prev.video_id != next_track.video_id {
                                let _ = self.store.record_history(scope_id, &prev);
                            }
                        }
                        state.current_track = Some(next_track);
                        state.current_token = state.enqueued_token.take().or(req_token);
                        state.offset_ms = req_offset.unwrap_or(0);
                    }
                } else {
                    if let Some(tok) = req_token {
                        state.current_token = Some(tok);
                    }
                    if let Some(off) = req_offset {
                        state.offset_ms = off;
                    }
                }
                state.is_playing = true;
                state.consecutive_failures = 0;
                state.last_error = None;
                state.last_error_at = None;
                self.store.save_state(&state)?;
                info!(scope_id, promoted, "AudioPlayer playback started");
                Ok(AlexaResponseEnvelope::empty())
            }
            "AudioPlayer.PlaybackStopped" => {
                let mut state = self.store.get_state(scope_id)?;
                state.is_playing = false;
                if let Some(off) = req_offset {
                    state.offset_ms = off;
                }
                self.store.save_state(&state)?;
                info!(
                    scope_id,
                    offset_ms = state.offset_ms,
                    "AudioPlayer playback stopped"
                );
                Ok(AlexaResponseEnvelope::empty())
            }
            "AudioPlayer.PlaybackNearlyFinished" => {
                self.handle_nearly_finished(scope_id, envelope, req_token)
                    .await
            }
            "AudioPlayer.PlaybackFinished" => {
                let mut state = self.store.get_state(scope_id)?;
                state.is_playing = false;
                state.offset_ms = 0;
                if let Some(ref track) = state.current_track {
                    let _ = self.store.record_history(scope_id, track);
                }
                self.store.save_state(&state)?;
                Ok(AlexaResponseEnvelope::empty())
            }
            "AudioPlayer.PlaybackFailed" => {
                let mut state = self.store.get_state(scope_id)?;
                state.is_playing = false;
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);

                let current_vid = state
                    .current_track
                    .as_ref()
                    .map_or("", |t| t.video_id.as_str());
                let stream_diag = self
                    .last_stream_error_hook
                    .as_ref()
                    .and_then(|hook| hook(current_vid));
                let is_bot_check = stream_diag.as_ref().is_some_and(|(_, bot)| *bot);
                let alexa_err = envelope
                    .request
                    .error
                    .as_ref()
                    .map_or_else(|| "MEDIA_ERROR_UNKNOWN".to_string(), ToString::to_string);
                let combined_reason = match &stream_diag {
                    Some((diag, _)) => format!("{alexa_err} ({diag})"),
                    None => alexa_err,
                };
                state.last_error = Some(combined_reason.clone());
                state.last_error_at = Some(Utc::now().to_rfc3339());
                warn!(
                    scope_id,
                    video_id = current_vid,
                    failures = state.consecutive_failures,
                    is_bot_check,
                    error = ?envelope.request.error,
                    stream_diagnostic = ?stream_diag.as_ref().map(|(r, _)| r.as_str()),
                    "AudioPlayer playback failed"
                );
                self.store.save_state(&state)?;

                // Stop immediately on systemic YouTube bot-check instead of spinning through 4 tracks.
                if is_bot_check {
                    return Ok(AlexaResponseEnvelope::audio_only(
                        AlexaDirective::AudioPlayerStop,
                    ));
                }

                if state.consecutive_failures <= self.max_consecutive_failures {
                    if let Some(next) = self.pop_next_for_scope(scope_id)? {
                        let (directive, token) = self.build_play_directive(
                            &next.track,
                            PlayBehavior::ReplaceAll,
                            0,
                            None,
                        )?;
                        self.prefetch_track(next.track.video_id.clone());
                        state.current_track = Some(next.track);
                        state.current_token = Some(token);
                        state.enqueued_track = None;
                        state.enqueued_token = None;
                        state.offset_ms = 0;
                        state.is_playing = true;
                        self.store.save_state(&state)?;
                        return Ok(AlexaResponseEnvelope::audio_only(directive));
                    }
                }
                Ok(AlexaResponseEnvelope::audio_only(
                    AlexaDirective::AudioPlayerStop,
                ))
            }
            _ => Ok(AlexaResponseEnvelope::empty()),
        }
    }

    async fn handle_nearly_finished(
        &self,
        scope_id: &str,
        envelope: &AlexaRequestEnvelope,
        req_token: Option<String>,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let state = self.store.get_state(scope_id)?;
        let prev_token = req_token.or(state.current_token.clone());

        let mut next_track = if state.loop_enabled {
            state.current_track.clone()
        } else {
            self.pop_next_for_scope(scope_id)?.map(|i| i.track)
        };

        // Continuous YouTube Radio autoplay refill when the queue runs dry.
        if next_track.is_none() && self.autoplay_enabled {
            if let Some(ref current) = state.current_track {
                let options = SearchOptions::from_locale(
                    envelope.request.locale.as_deref(),
                    &self.default_search.lang,
                    &self.default_search.region,
                    self.default_search.candidate_count,
                );
                match fetch_deduped_autoplay(
                    &self.store,
                    &self.youtube,
                    scope_id,
                    &current.video_id,
                    self.autoplay_queue_size,
                    &options,
                )
                .await
                {
                    Ok(mut tracks) if !tracks.is_empty() => {
                        let first = tracks.remove(0);
                        if !tracks.is_empty() {
                            let _ = self.store.enqueue(scope_id, &tracks, Some("autoplay"));
                        }
                        info!(
                            scope_id,
                            seed_video_id = %current.video_id,
                            next_video_id = %first.video_id,
                            next_title = %first.title,
                            remaining_queued = tracks.len(),
                            "refilled YouTube Radio autoplay on PlaybackNearlyFinished"
                        );
                        next_track = Some(first);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        crate::log_exception!(
                            warn,
                            err,
                            scope_id,
                            seed_video_id = %current.video_id,
                            "autoplay refill failed on PlaybackNearlyFinished"
                        );
                    }
                }
            }
        }

        if let Some(track) = next_track {
            let (directive, next_token) =
                self.build_play_directive(&track, PlayBehavior::Enqueue, 0, prev_token)?;
            self.prefetch_track(track.video_id.clone());
            // Keep `current_track`, `current_token`, and `offset_ms` untouched while Track A is
            // still playing; promote `enqueued_track` only when `PlaybackStarted` arrives.
            let mut updated = self.store.get_state(scope_id)?;
            updated.enqueued_track = Some(track);
            updated.enqueued_token = Some(next_token);
            self.store.save_state(&updated)?;
            return Ok(AlexaResponseEnvelope::audio_only(directive));
        }
        Ok(AlexaResponseEnvelope::empty())
    }
}
