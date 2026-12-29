use crate::alexa::{AlexaResponseEnvelope, LocalizedSpeech};
use crate::error::AppError;
use crate::modules::music::MusicModule;
use crate::playback::PlaylistPlayMode;

impl MusicModule {
    pub(crate) async fn handle_play_saved_playlist(
        &self,
        scope_id: &str,
        playlist_name: Option<String>,
        mode: PlaylistPlayMode,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let Some(name) = playlist_name.filter(|s| !s.trim().is_empty()) else {
            return Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("playlist_missing_name"),
                speech.get("welcome_reprompt"),
            ));
        };

        let Some((summary, tracks)) = (match self.store.ordered_playlist_tracks(&name, mode) {
            Ok(res) => Some(res),
            Err(AppError::NotFound(_)) => None,
            Err(e) => return Err(e),
        }) else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.render("playlist_not_found", &[("name", &name)]),
                true,
            ));
        };

        let Some((first, rest)) = tracks.split_first() else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.render("playlist_empty", &[("name", &summary.name)]),
                true,
            ));
        };

        // Replace scope queue with remaining tracks in the chosen sequential/random order.
        self.store.clear_queue(scope_id)?;
        if !rest.is_empty() {
            self.store.enqueue(scope_id, rest, Some("playlist"))?;
        }

        let mut state = self.store.get_state(scope_id)?;
        state.shuffle_enabled = mode == PlaylistPlayMode::Random;
        self.store.save_state(&state)?;

        let key = match mode {
            PlaylistPlayMode::Sequential => "playlist_playing_sequential",
            PlaylistPlayMode::Random => "playlist_playing_random",
        };
        let spoken = speech.render(key, &[("name", &summary.name), ("title", &first.title)]);
        self.start_track_with_preflight(scope_id, first, 0, spoken, speech)
            .await
    }

    pub(crate) fn handle_add_current_to_playlist(
        &self,
        scope_id: &str,
        playlist_name: Option<String>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let Some(name) = playlist_name.filter(|s| !s.trim().is_empty()) else {
            return Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("playlist_missing_name"),
                speech.get("welcome_reprompt"),
            ));
        };

        let state = self.store.get_state(scope_id)?;
        let Some(track) = state.current_track else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("playlist_no_current"),
                true,
            ));
        };

        let (summary, _) = self
            .store
            .add_tracks_to_playlist(&name, std::slice::from_ref(&track))?;
        let count_str = summary.track_count.to_string();
        Ok(AlexaResponseEnvelope::speak(
            speech.render(
                "playlist_added",
                &[
                    ("title", &track.title),
                    ("name", &summary.name),
                    ("count", &count_str),
                ],
            ),
            true,
        ))
    }

    pub(crate) async fn handle_add_song_to_playlist(
        &self,
        scope_id: &str,
        locale: Option<&str>,
        song_query: Option<String>,
        playlist_name: Option<String>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let Some(song) = song_query.filter(|s| !s.trim().is_empty()) else {
            return Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("missing_query"),
                speech.get("welcome_reprompt"),
            ));
        };
        let Some(name) = playlist_name.filter(|s| !s.trim().is_empty()) else {
            return Ok(AlexaResponseEnvelope::speak_with_reprompt(
                speech.get("playlist_missing_name"),
                speech.get("welcome_reprompt"),
            ));
        };

        let Ok(outcome) = self
            .search_with_audit(
                "AddSongToPlaylistIntent",
                scope_id,
                locale,
                &song,
                1,
                "added_to_playlist",
            )
            .await
        else {
            return Ok(AlexaResponseEnvelope::speak(speech.get("error"), true));
        };
        let Some(track) = outcome.tracks.first() else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.render("not_found", &[("query", &song)]),
                true,
            ));
        };

        let (summary, _) = self
            .store
            .add_tracks_to_playlist(&name, std::slice::from_ref(track))?;
        let count_str = summary.track_count.to_string();
        Ok(AlexaResponseEnvelope::speak(
            speech.render(
                "playlist_added",
                &[
                    ("title", &track.title),
                    ("name", &summary.name),
                    ("count", &count_str),
                ],
            ),
            true,
        ))
    }

    pub(crate) fn handle_list_playlists(
        &self,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let lists = self.store.list_playlists()?;
        if lists.is_empty() {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("playlists_empty"),
                true,
            ));
        }
        let names = lists
            .iter()
            .map(|p| format!("{} ({})", p.name, p.track_count))
            .collect::<Vec<_>>()
            .join(", ");
        Ok(AlexaResponseEnvelope::speak(
            speech.render("playlists_list", &[("names", &names)]),
            true,
        ))
    }
}
