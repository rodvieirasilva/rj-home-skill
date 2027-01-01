use crate::alexa::{AlexaDirective, AlexaResponseEnvelope, LocalizedSpeech};
use crate::error::AppError;
use crate::modules::music::autoplay::fetch_deduped_autoplay;
use crate::modules::music::{render_playing, MusicModule};
use crate::youtube::SearchOptions;

impl MusicModule {
    pub(crate) fn handle_pause(
        &self,
        scope_id: &str,
        offset_from_ctx: Option<u64>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let mut state = self.store.get_state(scope_id)?;
        if let Some(off) = offset_from_ctx {
            state.offset_ms = off;
        }
        state.is_playing = false;
        self.store.save_state(&state)?;
        Ok(AlexaResponseEnvelope::speak(speech.get("paused"), true)
            .with_directive(AlexaDirective::AudioPlayerStop))
    }

    pub(crate) fn handle_stop(
        &self,
        scope_id: &str,
        offset_from_ctx: Option<u64>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let mut state = self.store.get_state(scope_id)?;
        if let Some(off) = offset_from_ctx {
            state.offset_ms = off;
        }
        state.is_playing = false;
        self.store.save_state(&state)?;
        Ok(AlexaResponseEnvelope::speak(speech.get("stopped"), true)
            .with_directive(AlexaDirective::AudioPlayerStop))
    }

    pub(crate) async fn handle_resume(
        &self,
        scope_id: &str,
        locale: Option<&str>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let state = self.store.get_state(scope_id)?;
        let Some(track) = state.current_track else {
            return self.handle_next(scope_id, locale, speech).await;
        };
        let text = speech.render("resuming", &[("title", &track.title)]);
        self.start_track_with_preflight(scope_id, &track, state.offset_ms, text, speech)
            .await
    }

    pub(crate) async fn handle_next(
        &self,
        scope_id: &str,
        locale: Option<&str>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        if let Some(item) = self.pop_next_for_scope(scope_id)? {
            let text = render_playing(speech, &item.track);
            return self
                .start_track_with_preflight(scope_id, &item.track, 0, text, speech)
                .await;
        }
        let state = self.store.get_state(scope_id)?;
        if state.loop_enabled {
            if let Some(track) = state.current_track {
                let text = render_playing(speech, &track);
                return self
                    .start_track_with_preflight(scope_id, &track, 0, text, speech)
                    .await;
            }
        }
        if self.autoplay_enabled {
            if let Some(ref current) = state.current_track {
                let options = SearchOptions::from_locale(
                    locale,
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
                        let text = render_playing(speech, &first);
                        return self
                            .start_track_with_preflight(scope_id, &first, 0, text, speech)
                            .await;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        crate::log_exception!(
                            warn,
                            err,
                            scope_id,
                            "autoplay refill failed on AMAZON.NextIntent"
                        );
                    }
                }
            }
        }
        Ok(AlexaResponseEnvelope::speak(speech.get("no_next"), true))
    }

    pub(crate) async fn handle_previous(
        &self,
        scope_id: &str,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let history = self.store.list_history(scope_id, 5)?;
        let state = self.store.get_state(scope_id)?;
        if let Some(prev) = history.into_iter().find(|h| {
            state
                .current_track
                .as_ref()
                .is_none_or(|cur| cur.video_id != h.track.video_id)
        }) {
            if let Some(cur) = state.current_track {
                let _ = self.store.enqueue_front(scope_id, &cur, Some("previous"));
            }
            let text = render_playing(speech, &prev.track);
            return self
                .start_track_with_preflight(scope_id, &prev.track, 0, text, speech)
                .await;
        }

        if let Some(cur) = state.current_track {
            let text = speech.render("restarting", &[("title", &cur.title)]);
            return self
                .start_track_with_preflight(scope_id, &cur, 0, text, speech)
                .await;
        }

        Ok(AlexaResponseEnvelope::speak(
            speech.get("no_previous"),
            true,
        ))
    }

    /// `"Alexa, reiniciar"` / `"Alexa, start over"` while playing: chain into `PlayMusicIntent`
    /// so the user can pick a new song directly without saying the invocation name or a Routine.
    pub(crate) fn handle_start_over(speech: LocalizedSpeech) -> AlexaResponseEnvelope {
        Self::elicit_play_music_response(
            speech.get("missing_query"),
            speech.get("welcome_reprompt"),
        )
    }

    /// `"Alexa, repetir"` / `"Alexa, repeat"`: restart the current track from 0 ms.
    pub(crate) async fn handle_repeat(
        &self,
        scope_id: &str,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let state = self.store.get_state(scope_id)?;
        let Some(track) = state.current_track else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("nothing_playing"),
                true,
            ));
        };
        let text = speech.render("restarting", &[("title", &track.title)]);
        self.start_track_with_preflight(scope_id, &track, 0, text, speech)
            .await
    }

    pub(crate) fn handle_toggle_loop(
        &self,
        scope_id: &str,
        enabled: bool,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let mut state = self.store.get_state(scope_id)?;
        state.loop_enabled = enabled;
        self.store.save_state(&state)?;
        let key = if enabled { "loop_on" } else { "loop_off" };
        Ok(AlexaResponseEnvelope::speak(speech.get(key), true))
    }

    pub(crate) fn handle_toggle_shuffle(
        &self,
        scope_id: &str,
        enabled: bool,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let mut state = self.store.get_state(scope_id)?;
        state.shuffle_enabled = enabled;
        self.store.save_state(&state)?;
        if enabled {
            let _ = self.store.shuffle_queue(scope_id);
        }
        let key = if enabled { "shuffle_on" } else { "shuffle_off" };
        Ok(AlexaResponseEnvelope::speak(speech.get(key), true))
    }
}
