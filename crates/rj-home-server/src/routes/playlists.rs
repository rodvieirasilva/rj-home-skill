use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use rj_home_core::playback::store::DEFAULT_SCOPE;
use rj_home_core::playback::{
    PlaylistDetail, PlaylistPlayMode, PlaylistSummary, PlaylistTrack, QueueItem,
};
use rj_home_core::AppError;
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct AddPlaylistTrackRequest {
    pub query: String,
}

#[derive(Debug, Deserialize)]
pub struct PlayPlaylistRequest {
    #[serde(default)]
    pub mode: PlaylistPlayMode,
    pub scope: Option<String>,
    #[serde(default = "default_true")]
    pub replace_queue: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlaylistsListResponse {
    pub playlists: Vec<PlaylistSummary>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlaylistAddResponse {
    pub playlist: PlaylistSummary,
    pub added: Vec<PlaylistTrack>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlaylistPlayResponse {
    pub playlist: PlaylistSummary,
    pub mode: PlaylistPlayMode,
    pub scope_id: String,
    pub queued: Vec<QueueItem>,
    pub first_stream_url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlaylistDeleteResponse {
    pub name: String,
    pub deleted: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlaylistRemoveTrackResponse {
    pub name: String,
    pub video_id: String,
    pub removed: usize,
}

pub async fn list_playlists(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let playlists = state.store.list_playlists()?;
    Ok((StatusCode::OK, Json(PlaylistsListResponse { playlists })))
}

pub async fn get_playlist(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let detail: PlaylistDetail = state
        .store
        .get_playlist(&name)?
        .ok_or_else(|| AppError::not_found(format!("playlist '{name}' not found")))?;
    Ok((StatusCode::OK, Json(detail)))
}

pub async fn add_playlist_tracks(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<AddPlaylistTrackRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let query = body.query.trim();
    if query.is_empty() {
        return Err(AppError::validation("query must not be empty").into());
    }
    let limit = if query.starts_with("http://") || query.starts_with("https://") {
        25
    } else {
        1
    };
    let outcome = state.youtube.search(query, limit).await?;
    if outcome.tracks.is_empty() {
        return Err(AppError::not_found(format!("no YouTube results for '{query}'")).into());
    }
    let to_add = if outcome.is_playlist {
        outcome.tracks.as_slice()
    } else {
        &outcome.tracks[..1]
    };
    let (playlist, added) = state.store.add_tracks_to_playlist(&name, to_add)?;
    Ok((
        StatusCode::OK,
        Json(PlaylistAddResponse { playlist, added }),
    ))
}

pub async fn remove_playlist_track(
    State(state): State<AppState>,
    Path((name, video_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let removed = state.store.remove_track_from_playlist(&name, &video_id)?;
    Ok((
        StatusCode::OK,
        Json(PlaylistRemoveTrackResponse {
            name,
            video_id,
            removed,
        }),
    ))
}

pub async fn delete_playlist(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let deleted = state.store.delete_playlist(&name)?;
    Ok((
        StatusCode::OK,
        Json(PlaylistDeleteResponse { name, deleted }),
    ))
}

pub async fn play_playlist(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<PlayPlaylistRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let scope = body
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SCOPE);
    let (playlist, tracks) = state.store.ordered_playlist_tracks(&name, body.mode)?;
    if tracks.is_empty() {
        return Err(
            AppError::not_found(format!("playlist '{}' has no tracks", playlist.name)).into(),
        );
    }

    if body.replace_queue {
        state.store.clear_queue(scope)?;
    }
    let queued = state.store.enqueue(scope, &tracks, Some("playlist"))?;

    let mut playback_state = state.store.get_state(scope)?;
    playback_state.shuffle_enabled = body.mode == PlaylistPlayMode::Random;
    state.store.save_state(&playback_state)?;

    let first_vid = tracks[0].video_id.clone();
    let token = state.signer.sign(&first_vid)?;
    let first_stream_url = state.config.stream_url_for_token(&token);

    let yt = state.youtube.clone();
    tokio::spawn(async move {
        let _ = yt.resolve_stream(&first_vid).await;
    });

    Ok((
        StatusCode::OK,
        Json(PlaylistPlayResponse {
            playlist,
            mode: body.mode,
            scope_id: scope.to_string(),
            queued,
            first_stream_url,
        }),
    ))
}
