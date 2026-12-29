mod audio_events;
mod autoplay;
mod controls;
mod dispatch;
mod intents;
mod search_audit;
pub mod seek;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::Utc;
use tracing::warn;

use crate::alexa::{
    AlexaDirective, AlexaResponseEnvelope, AudioImage, AudioImageSource, AudioItem, AudioMetadata,
    AudioStream, DialogIntent, DialogSlot, LocalizedSpeech, PlayBehavior,
};
use crate::error::AppError;
use crate::playback::{store::DEFAULT_SCOPE, PlaybackStore, Track};
use crate::stream::StreamTokenSigner;
use crate::whatsapp::WhatsAppSender;
use crate::youtube::{SearchOptions, YouTubeProvider};

/// Optional callback triggered whenever a track is about to play or is enqueued next.
pub type PrefetchHook = Arc<dyn Fn(String) + Send + Sync>;

/// Result of a bounded pre-flight stream readiness check before returning `AudioPlayer.Play`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightStatus {
    /// First audio bytes are already buffered and ready for Echo.
    Ready,
    /// Pre-warmer is still fetching; proceed optimistically so Alexa never times out.
    Pending,
    /// Stream failed fast before playback could start.
    Failed { reason: String, is_bot_check: bool },
}

/// Optional async pre-flight check run during voice intents so Alexa can speak an error
/// if YouTube fails fast instead of announcing "Playing..." and going silent.
pub type PreflightHook =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = PreflightStatus> + Send>> + Send + Sync>;

/// Optional callback returning the last recorded stream failure `(reason, is_bot_check)` for a video or globally.
pub type LastStreamErrorHook = Arc<dyn Fn(&str) -> Option<(String, bool)> + Send + Sync>;

/// Milestone 1 capability: play any music from YouTube via Alexa AudioPlayer + persistent queue.
pub struct MusicModule {
    pub(crate) store: PlaybackStore,
    pub(crate) youtube: Arc<dyn YouTubeProvider>,
    signer: StreamTokenSigner,
    public_base_url: String,
    pub(crate) max_consecutive_failures: u32,
    pub(crate) default_search: SearchOptions,
    pub(crate) autoplay_enabled: bool,
    pub(crate) autoplay_queue_size: usize,
    prefetch_hook: Option<PrefetchHook>,
    preflight_hook: Option<PreflightHook>,
    pub(crate) last_stream_error_hook: Option<LastStreamErrorHook>,
    pub(crate) whatsapp: Option<Arc<dyn WhatsAppSender>>,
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
            preflight_hook: None,
            last_stream_error_hook: None,
            whatsapp: None,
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

    #[must_use]
    pub fn with_preflight_hook(mut self, hook: PreflightHook) -> Self {
        self.preflight_hook = Some(hook);
        self
    }

    #[must_use]
    pub fn with_last_stream_error_hook(mut self, hook: LastStreamErrorHook) -> Self {
        self.last_stream_error_hook = Some(hook);
        self
    }

    #[must_use]
    pub fn with_whatsapp(mut self, sender: Arc<dyn WhatsAppSender>) -> Self {
        self.whatsapp = Some(sender);
        self
    }

    /// Trigger background stream pre-warming AND stream URL cache resolution in parallel
    /// so fresh starts, `HEAD` probes, and `Range` seeks all start with minimal latency.
    pub fn prefetch_track(&self, video_id: String) {
        if let Some(ref hook) = self.prefetch_hook {
            hook(video_id.clone());
        }
        let yt = self.youtube.clone();
        tokio::spawn(async move {
            let _ = yt.resolve_stream(&video_id).await;
        });
    }

    /// Run optional bounded pre-flight check for a track before sending `AudioPlayer.Play`.
    pub(crate) async fn preflight_track(&self, video_id: &str) -> PreflightStatus {
        match self.preflight_hook {
            Some(ref hook) => hook(video_id.to_string()).await,
            None => PreflightStatus::Pending,
        }
    }

    pub(crate) fn record_playback_error(
        &self,
        scope_id: &str,
        track: Option<&Track>,
        reason: &str,
    ) {
        if let Ok(mut state) = self.store.get_state(scope_id) {
            if let Some(t) = track {
                state.current_track = Some(t.clone());
            }
            state.is_playing = false;
            state.last_error = Some(reason.to_string());
            state.last_error_at = Some(Utc::now().to_rfc3339());
            let _ = self.store.save_state(&state);
        }
    }

    pub(crate) fn spoken_playback_error(
        speech: LocalizedSpeech,
        is_bot_check: bool,
    ) -> AlexaResponseEnvelope {
        let key = if is_bot_check {
            "youtube_unavailable"
        } else {
            "playback_failed"
        };
        AlexaResponseEnvelope::speak(speech.get(key), true)
    }

    pub(crate) fn build_play_directive(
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
        state.enqueued_track = None;
        state.enqueued_token = None;
        state.offset_ms = offset_ms;
        state.is_playing = true;
        state.consecutive_failures = 0;
        state.last_error = None;
        state.last_error_at = None;
        self.store.save_state(&state)?;

        if offset_ms == 0 {
            self.prefetch_track(track.video_id.clone());
        } else {
            let yt = self.youtube.clone();
            let vid = track.video_id.clone();
            tokio::spawn(async move {
                let _ = yt.resolve_stream(&vid).await;
            });
        }

        Ok(AlexaResponseEnvelope::speak(spoken_text, true).with_directive(directive))
    }

    /// Run bounded stream preflight before returning `AudioPlayer.Play` so fast YouTube failures
    /// speak an informative error directly in Alexa instead of announcing "Playing..." and going silent.
    pub(crate) async fn start_track_with_preflight(
        &self,
        scope_id: &str,
        track: &Track,
        offset_ms: u64,
        spoken_text: String,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        match self.preflight_track(&track.video_id).await {
            PreflightStatus::Failed {
                reason,
                is_bot_check,
            } => {
                warn!(
                    scope_id,
                    video_id = %track.video_id,
                    is_bot_check,
                    reason = %reason,
                    "track failed stream preflight; returning spoken Alexa error"
                );
                self.record_playback_error(scope_id, Some(track), &reason);
                Ok(Self::spoken_playback_error(speech, is_bot_check))
            }
            PreflightStatus::Ready | PreflightStatus::Pending => {
                self.start_track_response(scope_id, track, offset_ms, spoken_text)
            }
        }
    }

    pub(crate) fn pop_next_for_scope(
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

    pub(crate) fn pop_next_user_queued_for_scope(
        &self,
        scope_id: &str,
    ) -> Result<Option<crate::playback::QueueItem>, AppError> {
        if let Some(item) = self
            .store
            .pop_next_excluding_requester(scope_id, "autoplay")?
        {
            return Ok(Some(item));
        }
        if scope_id != DEFAULT_SCOPE {
            return self
                .store
                .pop_next_excluding_requester(DEFAULT_SCOPE, "autoplay");
        }
        Ok(None)
    }

    pub(crate) fn elicit_play_music_response(
        prompt: String,
        reprompt: String,
    ) -> AlexaResponseEnvelope {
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
        AlexaResponseEnvelope::speak_with_reprompt(prompt, reprompt).with_directive(elicit)
    }

    pub(crate) fn queue_count_for_scope(&self, scope_id: &str) -> Result<usize, AppError> {
        let mut count = self.store.list_queue(scope_id)?.len();
        if scope_id != DEFAULT_SCOPE {
            count += self.store.list_queue(DEFAULT_SCOPE)?.len();
        }
        Ok(count)
    }
}

pub(crate) fn render_playing(speech: LocalizedSpeech, track: &Track) -> String {
    if track.artist.is_empty() || track.artist.eq_ignore_ascii_case("YouTube") {
        speech.render("playing_title_only", &[("title", &track.title)])
    } else {
        speech.render(
            "playing",
            &[("title", &track.title), ("artist", &track.artist)],
        )
    }
}
