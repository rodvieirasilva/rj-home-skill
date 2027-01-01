use std::collections::HashSet;
use std::sync::Arc;

use tracing::info;

use crate::alexa::{AlexaDirective, AlexaResponseEnvelope, PlayBehavior};
use crate::error::AppError;
use crate::modules::music::MusicModule;
use crate::playback::{PlaybackStore, Track};
use crate::youtube::{SearchOptions, YouTubeProvider};

impl MusicModule {
    /// Spawn a background task to populate YouTube Radio Mix (`RD<video_id>`) autoplay tracks
    /// without adding any latency to the Alexa response.
    pub(crate) fn spawn_autoplay_seed(
        &self,
        scope_id: &str,
        seed_video_id: &str,
        locale: Option<&str>,
    ) {
        if !self.autoplay_enabled {
            return;
        }
        let _ = self.store.clear_queue_by_requester(scope_id, "autoplay");
        let store = self.store.clone();
        let youtube = self.youtube.clone();
        let scope = scope_id.to_string();
        let seed = seed_video_id.to_string();
        let limit = self.autoplay_queue_size;
        let options = SearchOptions::from_locale(
            locale,
            &self.default_search.lang,
            &self.default_search.region,
            self.default_search.candidate_count,
        );

        tokio::spawn(async move {
            match fetch_deduped_autoplay(&store, &youtube, &scope, &seed, limit, &options).await {
                Ok(tracks) if !tracks.is_empty() => {
                    let count = tracks.len();
                    if let Err(err) = store.enqueue(&scope, &tracks, Some("autoplay")) {
                        crate::log_exception!(warn, err, scope = %scope, "failed to enqueue autoplay tracks");
                    } else {
                        info!(
                            scope = %scope,
                            seed_video_id = %seed,
                            queued = count,
                            next_title = %tracks[0].title,
                            "seeded YouTube Radio autoplay queue"
                        );
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    crate::log_exception!(warn, err, seed_video_id = %seed, "background autoplay fetch failed");
                }
            }
        });
    }

    pub(crate) async fn handle_playback_controller(
        &self,
        scope_id: &str,
        req_type: &str,
        offset_from_ctx: Option<u64>,
        locale: Option<&str>,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        match req_type {
            "PlaybackController.PlayCommandIssued" => {
                let state = self.store.get_state(scope_id)?;
                if let Some(ref track) = state.current_track {
                    let (dir, tok) = self.build_play_directive(
                        track,
                        PlayBehavior::ReplaceAll,
                        state.offset_ms,
                        None,
                    )?;
                    self.prefetch_track(track.video_id.clone());
                    let mut updated = state;
                    updated.current_token = Some(tok);
                    updated.enqueued_track = None;
                    updated.enqueued_token = None;
                    updated.is_playing = true;
                    self.store.save_state(&updated)?;
                    Ok(AlexaResponseEnvelope::audio_only(dir))
                } else {
                    Ok(AlexaResponseEnvelope::empty())
                }
            }
            "PlaybackController.PauseCommandIssued" => {
                let mut state = self.store.get_state(scope_id)?;
                if let Some(off) = offset_from_ctx {
                    state.offset_ms = off;
                }
                state.is_playing = false;
                self.store.save_state(&state)?;
                Ok(AlexaResponseEnvelope::audio_only(
                    AlexaDirective::AudioPlayerStop,
                ))
            }
            "PlaybackController.NextCommandIssued" => {
                let state = self.store.get_state(scope_id)?;
                let mut next_track = self.pop_next_for_scope(scope_id)?.map(|i| i.track);
                if next_track.is_none() && state.loop_enabled {
                    next_track.clone_from(&state.current_track);
                }
                if next_track.is_none() && self.autoplay_enabled {
                    if let Some(ref current) = state.current_track {
                        let options = SearchOptions::from_locale(
                            locale,
                            &self.default_search.lang,
                            &self.default_search.region,
                            self.default_search.candidate_count,
                        );
                        if let Ok(mut tracks) = fetch_deduped_autoplay(
                            &self.store,
                            &self.youtube,
                            scope_id,
                            &current.video_id,
                            self.autoplay_queue_size,
                            &options,
                        )
                        .await
                        {
                            if !tracks.is_empty() {
                                let first = tracks.remove(0);
                                if !tracks.is_empty() {
                                    let _ = self.store.enqueue(scope_id, &tracks, Some("autoplay"));
                                }
                                next_track = Some(first);
                            }
                        }
                    }
                }
                if let Some(track) = next_track {
                    let (dir, tok) =
                        self.build_play_directive(&track, PlayBehavior::ReplaceAll, 0, None)?;
                    self.prefetch_track(track.video_id.clone());
                    let mut updated = self.store.get_state(scope_id)?;
                    if let Some(prev) = updated.current_track.take() {
                        if prev.video_id != track.video_id {
                            let _ = self.store.record_history(scope_id, &prev);
                        }
                    }
                    updated.current_track = Some(track);
                    updated.current_token = Some(tok);
                    updated.enqueued_track = None;
                    updated.enqueued_token = None;
                    updated.offset_ms = 0;
                    updated.is_playing = true;
                    updated.last_error = None;
                    updated.last_error_at = None;
                    self.store.save_state(&updated)?;
                    Ok(AlexaResponseEnvelope::audio_only(dir))
                } else {
                    Ok(AlexaResponseEnvelope::empty())
                }
            }
            "PlaybackController.PreviousCommandIssued" => {
                let history = self.store.list_history(scope_id, 5)?;
                let mut state = self.store.get_state(scope_id)?;
                if let Some(prev) = history.into_iter().find(|h| {
                    state
                        .current_track
                        .as_ref()
                        .is_none_or(|cur| cur.video_id != h.track.video_id)
                }) {
                    if let Some(cur) = state.current_track.take() {
                        let _ = self.store.enqueue_front(scope_id, &cur, Some("previous"));
                    }
                    let (dir, tok) =
                        self.build_play_directive(&prev.track, PlayBehavior::ReplaceAll, 0, None)?;
                    self.prefetch_track(prev.track.video_id.clone());
                    state.current_track = Some(prev.track);
                    state.current_token = Some(tok);
                    state.enqueued_track = None;
                    state.enqueued_token = None;
                    state.offset_ms = 0;
                    state.is_playing = true;
                    self.store.save_state(&state)?;
                    return Ok(AlexaResponseEnvelope::audio_only(dir));
                }
                if let Some(ref track) = state.current_track {
                    let (dir, tok) =
                        self.build_play_directive(track, PlayBehavior::ReplaceAll, 0, None)?;
                    self.prefetch_track(track.video_id.clone());
                    state.current_token = Some(tok);
                    state.enqueued_track = None;
                    state.enqueued_token = None;
                    state.offset_ms = 0;
                    state.is_playing = true;
                    self.store.save_state(&state)?;
                    Ok(AlexaResponseEnvelope::audio_only(dir))
                } else {
                    Ok(AlexaResponseEnvelope::empty())
                }
            }
            _ => Ok(AlexaResponseEnvelope::empty()),
        }
    }
}

pub(crate) async fn fetch_deduped_autoplay(
    store: &PlaybackStore,
    youtube: &Arc<dyn YouTubeProvider>,
    scope_id: &str,
    seed_video_id: &str,
    limit: usize,
    options: &SearchOptions,
) -> Result<Vec<Track>, AppError> {
    let raw = youtube
        .related_tracks(seed_video_id, limit.saturating_add(4), options)
        .await?;
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(seed_video_id.to_string());

    if let Ok(history) = store.list_history(scope_id, 20) {
        for h in history {
            seen.insert(h.track.video_id);
        }
    }
    if let Ok(queued) = store.list_queue(scope_id) {
        for q in queued {
            seen.insert(q.track.video_id);
        }
    }

    Ok(raw
        .into_iter()
        .filter(|t| seen.insert(t.video_id.clone()))
        .take(limit)
        .collect())
}
