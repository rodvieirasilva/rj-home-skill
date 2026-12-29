use async_trait::async_trait;

use crate::alexa::{AlexaRequestEnvelope, AlexaResponseEnvelope, LocalizedSpeech};
use crate::error::AppError;
use crate::modules::music::MusicModule;
use crate::modules::{SkillContext, SkillModule};
use crate::playback::PlaylistPlayMode;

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
                        | "SeekForwardIntent"
                        | "SeekBackwardIntent"
                        | "SeekToIntent"
                        | "SendLinkWhatsAppIntent"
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
                        | "AMAZON.RepeatIntent"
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

        let ctx_offset = envelope
            .context
            .as_ref()
            .and_then(|c| c.audio_player.as_ref())
            .and_then(|a| a.offset_in_milliseconds);

        let locale = envelope.request.locale.as_deref();

        if req_type.starts_with("AudioPlayer.") {
            return self.handle_audio_event(&scope_id, envelope).await;
        }
        if req_type.starts_with("PlaybackController.") {
            return self
                .handle_playback_controller(&scope_id, req_type, ctx_offset, locale)
                .await;
        }
        if req_type == "LaunchRequest" {
            return self.handle_launch(&scope_id, speech).await;
        }

        let intent = envelope
            .request
            .intent
            .as_ref()
            .ok_or_else(|| AppError::validation("IntentRequest missing intent object"))?;

        match intent.name.as_str() {
            "PlayMusicIntent" => {
                self.handle_play_music(&scope_id, locale, intent.slot_value("query"), speech)
                    .await
            }
            "QueueMusicIntent" => {
                self.handle_queue_music(&scope_id, locale, intent.slot_value("query"), speech)
                    .await
            }
            "PlayQueueIntent" => self.handle_play_queue(&scope_id, speech).await,
            "WhatsPlayingIntent" => {
                self.handle_whats_playing(&scope_id, ctx_offset, locale, speech)
            }
            "SeekForwardIntent" => {
                let dur = intent.slot_value("duration");
                self.handle_seek_relative(
                    &scope_id,
                    true,
                    ctx_offset,
                    dur.as_deref(),
                    locale,
                    speech,
                )
            }
            "SeekBackwardIntent" => {
                let dur = intent.slot_value("duration");
                self.handle_seek_relative(
                    &scope_id,
                    false,
                    ctx_offset,
                    dur.as_deref(),
                    locale,
                    speech,
                )
            }
            "SeekToIntent" => {
                let dur = intent.slot_value("duration");
                self.handle_seek_to(&scope_id, dur.as_deref(), locale, speech)
            }
            "SendLinkWhatsAppIntent" => {
                self.handle_send_link_whatsapp(&scope_id, locale, speech)
                    .await
            }
            "PlayPlaylistIntent" => {
                self.handle_play_saved_playlist(
                    &scope_id,
                    intent.slot_value("playlist"),
                    PlaylistPlayMode::Sequential,
                    speech,
                )
                .await
            }
            "ShufflePlaylistIntent" => {
                self.handle_play_saved_playlist(
                    &scope_id,
                    intent.slot_value("playlist"),
                    PlaylistPlayMode::Random,
                    speech,
                )
                .await
            }
            "AddCurrentToPlaylistIntent" => self.handle_add_current_to_playlist(
                &scope_id,
                intent.slot_value("playlist"),
                speech,
            ),
            "AddSongToPlaylistIntent" => {
                self.handle_add_song_to_playlist(
                    &scope_id,
                    locale,
                    intent.slot_value("song"),
                    intent.slot_value("playlist"),
                    speech,
                )
                .await
            }
            "ListPlaylistsIntent" => self.handle_list_playlists(speech),
            "AMAZON.PauseIntent" => self.handle_pause(&scope_id, ctx_offset, speech),
            "AMAZON.ResumeIntent" => self.handle_resume(&scope_id, locale, speech).await,
            "AMAZON.NextIntent" => self.handle_next(&scope_id, locale, speech).await,
            "AMAZON.PreviousIntent" => self.handle_previous(&scope_id, speech).await,
            "AMAZON.StartOverIntent" => Ok(Self::handle_start_over(speech)),
            "AMAZON.RepeatIntent" => self.handle_repeat(&scope_id, speech).await,
            "AMAZON.LoopOnIntent" => self.handle_toggle_loop(&scope_id, true, speech),
            "AMAZON.LoopOffIntent" => self.handle_toggle_loop(&scope_id, false, speech),
            "AMAZON.ShuffleOnIntent" => self.handle_toggle_shuffle(&scope_id, true, speech),
            "AMAZON.ShuffleOffIntent" => self.handle_toggle_shuffle(&scope_id, false, speech),
            "AMAZON.StopIntent" | "AMAZON.CancelIntent" => {
                self.handle_stop(&scope_id, ctx_offset, speech)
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
