use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use tracing::{info, warn};

use crate::alexa::{
    AlexaDirective, AlexaRequestEnvelope, AlexaResponseEnvelope, AudioImage, AudioImageSource,
    AudioItem, AudioMetadata, AudioStream, DialogIntent, DialogSlot, LocalizedSpeech, PlayBehavior,
};
use crate::error::AppError;
use crate::modules::{SkillContext, SkillModule};
use crate::playback::{
    store::DEFAULT_SCOPE, AuditCandidate, PlaybackStore, PlaylistPlayMode, SearchAuditInput, Track,
};
use crate::stream::StreamTokenSigner;
use crate::youtube::{normalize_voice_query, SearchOptions, SearchOutcome, YouTubeProvider};

/// Optional callback triggered whenever a track is about to play or is enqueued next.
pub type PrefetchHook = Arc<dyn Fn(String) + Send + Sync>;

/// Milestone 1 capability: play any music from YouTube via Alexa AudioPlayer + persistent queue.
pub struct MusicModule {
    pub(crate) store: PlaybackStore,
    pub(crate) youtube: Arc<dyn YouTubeProvider>,
    signer: StreamTokenSigner,
    public_base_url: String,
    max_consecutive_failures: u32,
    default_search: SearchOptions,
    autoplay_enabled: bool,
    autoplay_queue_size: usize,
    prefetch_hook: Option<PrefetchHook>,
}

impl MusicModule {
    pub fn new(
        store: PlaybackStore,
        youtube: Arc<dyn YouTubeProvider>,
        signer: StreamTokenSigner,
        public_base_url: impl Into<String>,
        max_consecutive_failures: u32,
    ) -> Self {
        Self::with_search_defaults(
            store,
            youtube,
            signer,
            public_base_url,
            max_consecutive_failures,
            SearchOptions::default(),
        )
    }

    pub fn with_search_defaults(
        store: PlaybackStore,
        youtube: Arc<dyn YouTubeProvider>,
        signer: StreamTokenSigner,
        public_base_url: impl Into<String>,
        max_consecutive_failures: u32,
        default_search: SearchOptions,
    ) -> Self {
        Self {
            store,
            youtube,
            signer,
            public_base_url: public_base_url.into().trim_end_matches('/').to_string(),
            max_consecutive_failures,
            default_search,
            autoplay_enabled: true,
            autoplay_queue_size: 8,
            prefetch_hook: None,
        }
    }

    #[must_use]
    pub fn with_autoplay(mut self, enabled: bool, queue_size: usize) -> Self {
        self.autoplay_enabled = enabled;
        self.autoplay_queue_size = queue_size.clamp(1, 20);
        self
    }

    #[must_use]
    pub fn with_prefetch_hook(mut self, hook: PrefetchHook) -> Self {
        self.prefetch_hook = Some(hook);
        self
    }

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
                warn!(
                    intent,
                    locale = %options.locale,
                    search_lang = %options.lang,
                    search_region = %options.region,
                    raw_query,
                    normalized_query = %normalized,
                    error = %err,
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

    /// Trigger background stream pre-warming so audio starts immediately when Echo connects.
    pub fn prefetch_track(&self, video_id: String) {
        if let Some(ref hook) = self.prefetch_hook {
            hook(video_id);
            return;
        }
        let yt = self.youtube.clone();
        tokio::spawn(async move {
            let _ = yt.resolve_stream(&video_id).await;
        });
    }

    /// Spawn a background task to populate YouTube Radio Mix (`RD<video_id>`) autoplay tracks
    /// without adding any latency to the Alexa response.
    fn spawn_autoplay_seed(&self, scope_id: &str, seed_video_id: &str, locale: Option<&str>) {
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
                        warn!(scope = %scope, error = %err, "failed to enqueue autoplay tracks");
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
                    warn!(seed_video_id = %seed, error = %err, "background autoplay fetch failed");
                }
            }
        });
    }

    fn build_play_directive(
        &self,
        track: &Track,
        behavior: PlayBehavior,
        offset_ms: u64,
        expected_previous_token: Option<String>,
    ) -> Result<(AlexaDirective, String), AppError> {
        let signed = self.signer.sign(&track.video_id)?;
        let url = format!("{}/alexa/stream/{signed}", self.public_base_url);
        let stream_token = format!("{}:{}", track.video_id, uuid::Uuid::new_v4().simple());

        let thumb = track.display_thumbnail();
        let art = AudioImage {
            sources: vec![AudioImageSource { url: thumb.clone() }],
        };

        let directive = AlexaDirective::AudioPlayerPlay {
            play_behavior: behavior,
            audio_item: AudioItem {
                stream: AudioStream {
                    token: stream_token.clone(),
                    url,
                    expected_previous_token,
                    offset_in_milliseconds: offset_ms,
                },
                metadata: Some(AudioMetadata {
                    title: track.title.clone(),
                    subtitle: track.artist.clone(),
                    art: Some(art.clone()),
                    background_image: Some(art),
                }),
            },
        };
        Ok((directive, stream_token))
    }

    pub(crate) fn start_track_response(
        &self,
        scope_id: &str,
        track: &Track,
        offset_ms: u64,
        spoken_text: String,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let (directive, token) =
            self.build_play_directive(track, PlayBehavior::ReplaceAll, offset_ms, None)?;

        let mut state = self.store.get_state(scope_id)?;
        if let Some(prev) = state.current_track.take() {
            if prev.video_id != track.video_id {
                let _ = self.store.record_history(scope_id, &prev);
            }
        }
        state.current_track = Some(track.clone());
        state.current_token = Some(token);
        state.offset_ms = offset_ms;
        state.is_playing = true;
        state.consecutive_failures = 0;
        self.store.save_state(&state)?;

        self.prefetch_track(track.video_id.clone());

        Ok(AlexaResponseEnvelope::speak(spoken_text, true).with_directive(directive))
    }

    fn pop_next_for_scope(
        &self,
        scope_id: &str,
    ) -> Result<Option<crate::playback::QueueItem>, AppError> {
        if let Some(item) = self.store.pop_next(scope_id)? {
            return Ok(Some(item));
        }
        if scope_id != DEFAULT_SCOPE {
            return self.store.pop_next(DEFAULT_SCOPE);
        }
        Ok(None)
    }

    fn queue_count_for_scope(&self, scope_id: &str) -> Result<usize, AppError> {
        let mut count = self.store.list_queue(scope_id)?.len();
        if scope_id != DEFAULT_SCOPE {
            count += self.store.list_queue(DEFAULT_SCOPE)?.len();
        }
        Ok(count)
    }

    fn handle_launch(
        &self,
        scope_id: &str,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        if let Some(next_item) = self.pop_next_for_scope(scope_id)? {
            let text = render_playing(speech, &next_item.track);
            return self.start_track_response(scope_id, &next_item.track, 0, text);
        }

        Ok(AlexaResponseEnvelope::speak_with_reprompt(
            speech.get("welcome"),
            speech.get("welcome_reprompt"),
        ))
    }

    async fn handle_play_music(
        &self,
        scope_id: &str,
        locale: Option<&str>,
        query: Option<String>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let Some(q) = query.filter(|s| !s.trim().is_empty()) else {
            let mut slots = std::collections::HashMap::new();
            slots.insert(
                "query".to_string(),
                DialogSlot {
                    name: "query".to_string(),
                    confirmation_status: "NONE".to_string(),
                    value: None,
                },
            );
            let elicit = AlexaDirective::DialogElicitSlot {
                slot_to_elicit: "query".to_string(),
                updated_intent: DialogIntent {
                    name: "PlayMusicIntent".to_string(),
                    confirmation_status: "NONE".to_string(),
                    slots,
                },
            };
            return Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("missing_query"),
                speech.get("welcome_reprompt"),
            )
            .with_directive(elicit));
        };

        let limit = if q.starts_with("http://") || q.starts_with("https://") {
            15
        } else {
            1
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
            self.store.enqueue(scope_id, rest, Some("alexa"))?;
            let count_str = rest.len().to_string();
            let text = speech.render(
                "playing_playlist",
                &[("title", &first.title), ("count", &count_str)],
            );
            return self.start_track_response(scope_id, first, 0, text);
        }

        let text = render_playing(speech, first);
        let response = self.start_track_response(scope_id, first, 0, text)?;
        self.spawn_autoplay_seed(scope_id, &first.video_id, locale);
        Ok(response)
    }

    async fn handle_queue_music(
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
        let outcome = self
            .search_with_audit("QueueMusicIntent", scope_id, locale, &q, limit, "queued")
            .await?;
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

    fn handle_play_queue(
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
        self.start_track_response(scope_id, &next.track, 0, text)
    }

    fn handle_whats_playing(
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
        } else {
            speech.render(
                "whats_playing",
                &[("title", &track.title), ("artist", &track.artist)],
            )
        };
        Ok(AlexaResponseEnvelope::speak(text, true))
    }

    fn handle_pause(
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

    fn handle_resume(
        &self,
        scope_id: &str,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let state = self.store.get_state(scope_id)?;
        let Some(track) = state.current_track else {
            return self.handle_next_sync(scope_id, speech);
        };
        let text = speech.render("resuming", &[("title", &track.title)]);
        self.start_track_response(scope_id, &track, state.offset_ms, text)
    }

    fn handle_next_sync(
        &self,
        scope_id: &str,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        if let Some(item) = self.pop_next_for_scope(scope_id)? {
            let text = render_playing(speech, &item.track);
            return self.start_track_response(scope_id, &item.track, 0, text);
        }
        let state = self.store.get_state(scope_id)?;
        if state.loop_enabled {
            if let Some(track) = state.current_track {
                let text = render_playing(speech, &track);
                return self.start_track_response(scope_id, &track, 0, text);
            }
        }
        Ok(AlexaResponseEnvelope::speak(speech.get("no_next"), true))
    }

    fn handle_previous(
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
            return self.start_track_response(scope_id, &prev.track, 0, text);
        }

        if let Some(cur) = state.current_track {
            let text = speech.render("restarting", &[("title", &cur.title)]);
            return self.start_track_response(scope_id, &cur, 0, text);
        }

        Ok(AlexaResponseEnvelope::speak(
            speech.get("no_previous"),
            true,
        ))
    }

    fn handle_start_over(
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
        self.start_track_response(scope_id, &track, 0, text)
    }

    fn handle_toggle_loop(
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

    fn handle_toggle_shuffle(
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

    async fn handle_audio_event(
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
                state.is_playing = true;
                state.consecutive_failures = 0;
                if let Some(tok) = req_token {
                    state.current_token = Some(tok);
                }
                if let Some(off) = req_offset {
                    state.offset_ms = off;
                }
                self.store.save_state(&state)?;
                info!(scope_id, "AudioPlayer playback started");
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
                                warn!(
                                    scope_id,
                                    seed_video_id = %current.video_id,
                                    error = %err,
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
                    let mut updated = self.store.get_state(scope_id)?;
                    if let Some(prev) = updated.current_track.take() {
                        if prev.video_id != track.video_id {
                            let _ = self.store.record_history(scope_id, &prev);
                        }
                    }
                    updated.current_track = Some(track);
                    updated.current_token = Some(next_token);
                    updated.offset_ms = 0;
                    self.store.save_state(&updated)?;
                    return Ok(AlexaResponseEnvelope::audio_only(directive));
                }
                Ok(AlexaResponseEnvelope::empty())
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
                warn!(
                    scope_id,
                    failures = state.consecutive_failures,
                    error = ?envelope.request.error,
                    "AudioPlayer playback failed"
                );
                self.store.save_state(&state)?;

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
                        state.offset_ms = 0;
                        state.is_playing = true;
                        self.store.save_state(&state)?;
                        return Ok(AlexaResponseEnvelope::audio_only(directive));
                    }
                }
                Ok(AlexaResponseEnvelope::empty())
            }
            _ => Ok(AlexaResponseEnvelope::empty()),
        }
    }
}

async fn fetch_deduped_autoplay(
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

fn render_playing(speech: LocalizedSpeech, track: &Track) -> String {
    if track.artist.is_empty() || track.artist.eq_ignore_ascii_case("YouTube") {
        speech.render("playing_title_only", &[("title", &track.title)])
    } else {
        speech.render(
            "playing",
            &[("title", &track.title), ("artist", &track.artist)],
        )
    }
}

#[async_trait]
impl SkillModule for MusicModule {
    fn name(&self) -> &'static str {
        "music"
    }

    fn can_handle(&self, envelope: &AlexaRequestEnvelope) -> bool {
        let req_type = envelope.request.request_type.as_str();
        if req_type == "LaunchRequest"
            || req_type.starts_with("AudioPlayer.")
            || req_type.starts_with("PlaybackController.")
        {
            return true;
        }
        if req_type == "IntentRequest" {
            if let Some(intent) = &envelope.request.intent {
                return matches!(
                    intent.name.as_str(),
                    "PlayMusicIntent"
                        | "PlayQueueIntent"
                        | "QueueMusicIntent"
                        | "WhatsPlayingIntent"
                        | "PlayPlaylistIntent"
                        | "ShufflePlaylistIntent"
                        | "AddCurrentToPlaylistIntent"
                        | "AddSongToPlaylistIntent"
                        | "ListPlaylistsIntent"
                        | "AMAZON.PauseIntent"
                        | "AMAZON.ResumeIntent"
                        | "AMAZON.NextIntent"
                        | "AMAZON.PreviousIntent"
                        | "AMAZON.StartOverIntent"
                        | "AMAZON.LoopOnIntent"
                        | "AMAZON.LoopOffIntent"
                        | "AMAZON.ShuffleOnIntent"
                        | "AMAZON.ShuffleOffIntent"
                        | "AMAZON.StopIntent"
                        | "AMAZON.CancelIntent"
                        | "AMAZON.HelpIntent"
                        | "AMAZON.FallbackIntent"
                );
            }
        }
        false
    }

    async fn handle(
        &self,
        envelope: &AlexaRequestEnvelope,
        ctx: &SkillContext,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let scope_id = envelope.scope_id();
        let speech = LocalizedSpeech::new(envelope.request.locale.as_deref(), &ctx.default_locale);
        let req_type = envelope.request.request_type.as_str();

        if req_type.starts_with("AudioPlayer.") {
            return self.handle_audio_event(&scope_id, envelope).await;
        }

        if req_type.starts_with("PlaybackController.") {
            return match req_type {
                "PlaybackController.PlayCommandIssued" => {
                    let state = self.store.get_state(&scope_id)?;
                    if let Some(ref track) = state.current_track {
                        let (dir, tok) = self.build_play_directive(
                            track,
                            PlayBehavior::ReplaceAll,
                            state.offset_ms,
                            None,
                        )?;
                        let mut updated = state;
                        updated.current_token = Some(tok);
                        updated.is_playing = true;
                        self.store.save_state(&updated)?;
                        Ok(AlexaResponseEnvelope::audio_only(dir))
                    } else {
                        Ok(AlexaResponseEnvelope::empty())
                    }
                }
                "PlaybackController.PauseCommandIssued" => Ok(AlexaResponseEnvelope::audio_only(
                    AlexaDirective::AudioPlayerStop,
                )),
                "PlaybackController.NextCommandIssued" => {
                    if let Some(item) = self.store.pop_next(&scope_id)? {
                        let (dir, tok) = self.build_play_directive(
                            &item.track,
                            PlayBehavior::ReplaceAll,
                            0,
                            None,
                        )?;
                        let mut state = self.store.get_state(&scope_id)?;
                        state.current_track = Some(item.track);
                        state.current_token = Some(tok);
                        state.offset_ms = 0;
                        state.is_playing = true;
                        self.store.save_state(&state)?;
                        Ok(AlexaResponseEnvelope::audio_only(dir))
                    } else {
                        Ok(AlexaResponseEnvelope::empty())
                    }
                }
                "PlaybackController.PreviousCommandIssued" => {
                    let state = self.store.get_state(&scope_id)?;
                    if let Some(ref track) = state.current_track {
                        let (dir, tok) =
                            self.build_play_directive(track, PlayBehavior::ReplaceAll, 0, None)?;
                        let mut updated = state;
                        updated.current_token = Some(tok);
                        updated.offset_ms = 0;
                        updated.is_playing = true;
                        self.store.save_state(&updated)?;
                        Ok(AlexaResponseEnvelope::audio_only(dir))
                    } else {
                        Ok(AlexaResponseEnvelope::empty())
                    }
                }
                _ => Ok(AlexaResponseEnvelope::empty()),
            };
        }

        if req_type == "LaunchRequest" {
            return self.handle_launch(&scope_id, speech);
        }

        let intent = envelope
            .request
            .intent
            .as_ref()
            .ok_or_else(|| AppError::validation("IntentRequest missing intent object"))?;

        let ctx_offset = envelope
            .context
            .as_ref()
            .and_then(|c| c.audio_player.as_ref())
            .and_then(|a| a.offset_in_milliseconds);

        let locale = envelope.request.locale.as_deref();

        match intent.name.as_str() {
            "PlayMusicIntent" => {
                let query = intent.slot_value("query");
                self.handle_play_music(&scope_id, locale, query, speech)
                    .await
            }
            "QueueMusicIntent" => {
                let query = intent.slot_value("query");
                self.handle_queue_music(&scope_id, locale, query, speech)
                    .await
            }
            "PlayQueueIntent" => self.handle_play_queue(&scope_id, speech),
            "WhatsPlayingIntent" => self.handle_whats_playing(&scope_id, speech),
            "PlayPlaylistIntent" => {
                let name = intent.slot_value("playlist");
                self.handle_play_saved_playlist(
                    &scope_id,
                    name,
                    PlaylistPlayMode::Sequential,
                    speech,
                )
            }
            "ShufflePlaylistIntent" => {
                let name = intent.slot_value("playlist");
                self.handle_play_saved_playlist(&scope_id, name, PlaylistPlayMode::Random, speech)
            }
            "AddCurrentToPlaylistIntent" => {
                let name = intent.slot_value("playlist");
                self.handle_add_current_to_playlist(&scope_id, name, speech)
            }
            "AddSongToPlaylistIntent" => {
                let song = intent.slot_value("song");
                let name = intent.slot_value("playlist");
                self.handle_add_song_to_playlist(&scope_id, locale, song, name, speech)
                    .await
            }
            "ListPlaylistsIntent" => self.handle_list_playlists(speech),
            "AMAZON.PauseIntent" => self.handle_pause(&scope_id, ctx_offset, speech),
            "AMAZON.ResumeIntent" => self.handle_resume(&scope_id, speech),
            "AMAZON.NextIntent" => self.handle_next_sync(&scope_id, speech),
            "AMAZON.PreviousIntent" => self.handle_previous(&scope_id, speech),
            "AMAZON.StartOverIntent" => self.handle_start_over(&scope_id, speech),
            "AMAZON.LoopOnIntent" => self.handle_toggle_loop(&scope_id, true, speech),
            "AMAZON.LoopOffIntent" => self.handle_toggle_loop(&scope_id, false, speech),
            "AMAZON.ShuffleOnIntent" => self.handle_toggle_shuffle(&scope_id, true, speech),
            "AMAZON.ShuffleOffIntent" => self.handle_toggle_shuffle(&scope_id, false, speech),
            "AMAZON.StopIntent" | "AMAZON.CancelIntent" => {
                let mut state = self.store.get_state(&scope_id)?;
                if let Some(off) = ctx_offset {
                    state.offset_ms = off;
                }
                state.is_playing = false;
                self.store.save_state(&state)?;
                Ok(AlexaResponseEnvelope::speak(speech.get("stopped"), true)
                    .with_directive(AlexaDirective::AudioPlayerStop))
            }
            "AMAZON.HelpIntent" => Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("help"),
                speech.get("welcome_reprompt"),
            )),
            _ => Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("fallback"),
                speech.get("welcome_reprompt"),
            )),
        }
    }
}
