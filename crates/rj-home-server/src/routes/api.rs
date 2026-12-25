use std::time::Instant;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use rj_home_core::playback::store::DEFAULT_SCOPE;
use rj_home_core::playback::{
    AuditCandidate, PlaybackSnapshot, QueueItem, SearchAuditEntry, SearchAuditInput, Track,
};
use rj_home_core::youtube::{normalize_voice_query, ResolvedStream};
use rj_home_core::AppError;
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ScopeQuery {
    pub scope: Option<String>,
    pub history_limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct PlayRequest {
    pub query: String,
    pub scope: Option<String>,
    #[serde(default)]
    pub replace_queue: bool,
}

#[derive(Debug, Deserialize)]
pub struct QueueAddRequest {
    pub query: String,
    pub scope: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    pub q: String,
    pub limit: Option<usize>,
    #[serde(default)]
    pub resolve_stream: bool,
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AuditsResponse {
    pub audits: Vec<SearchAuditEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StatusResponse {
    pub snapshot: PlaybackSnapshot,
    pub modules: Vec<String>,
    pub public_base_url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlayResponse {
    pub scope_id: String,
    pub replaced_queue: bool,
    pub queued: Vec<QueueItem>,
    pub stream_url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueListResponse {
    pub scope_id: String,
    pub items: Vec<QueueItem>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueClearResponse {
    pub scope_id: String,
    pub cleared: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub is_playlist: bool,
    pub tracks: Vec<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_stream: Option<ResolvedStream>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_stream_url: Option<String>,
}

pub async fn get_status(
    State(state): State<AppState>,
    Query(params): Query<ScopeQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let scope = resolve_scope(params.scope.as_deref());
    let limit = params.history_limit.unwrap_or(10).clamp(1, 50);
    let snapshot = state.store.snapshot(scope, limit)?;
    let resp = StatusResponse {
        snapshot,
        modules: state
            .registry
            .module_names()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect(),
        public_base_url: state.config.public_base_url.clone(),
    };
    Ok((StatusCode::OK, Json(resp)))
}

pub async fn play_now(
    State(state): State<AppState>,
    Json(body): Json<PlayRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let query = body.query.trim();
    if query.is_empty() {
        return Err(AppError::validation("query must not be empty").into());
    }
    let scope = resolve_scope(body.scope.as_deref());
    let started = Instant::now();
    let outcome = state.youtube.search(query, 10).await?;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    record_api_audit(
        &state,
        "api.play",
        scope,
        query,
        &outcome.tracks,
        if outcome.tracks.is_empty() {
            "not_found"
        } else {
            "queued"
        },
        duration_ms,
    );
    if outcome.tracks.is_empty() {
        return Err(AppError::not_found(format!("no YouTube results for '{query}'")).into());
    }

    if body.replace_queue {
        state.store.clear_queue(scope)?;
    }

    let queued = if outcome.is_playlist {
        state.store.enqueue(scope, &outcome.tracks, Some("api"))?
    } else if body.replace_queue {
        state
            .store
            .enqueue(scope, &outcome.tracks[..1], Some("api"))?
    } else {
        vec![state
            .store
            .enqueue_front(scope, &outcome.tracks[0], Some("api"))?]
    };

    let first = &outcome.tracks[0];
    let token = state.signer.sign(&first.video_id)?;
    let stream_url = state.config.stream_url_for_token(&token);

    // Warm stream cache in the background.
    let yt = state.youtube.clone();
    let vid = first.video_id.clone();
    tokio::spawn(async move {
        let _ = yt.resolve_stream(&vid).await;
    });

    Ok((
        StatusCode::OK,
        Json(PlayResponse {
            scope_id: scope.to_string(),
            replaced_queue: body.replace_queue,
            queued,
            stream_url,
        }),
    ))
}

pub async fn list_queue(
    State(state): State<AppState>,
    Query(params): Query<ScopeQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let scope = resolve_scope(params.scope.as_deref());
    let items = state.store.list_queue(scope)?;
    Ok((
        StatusCode::OK,
        Json(QueueListResponse {
            scope_id: scope.to_string(),
            items,
        }),
    ))
}

pub async fn add_queue(
    State(state): State<AppState>,
    Json(body): Json<QueueAddRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let query = body.query.trim();
    if query.is_empty() {
        return Err(AppError::validation("query must not be empty").into());
    }
    let scope = resolve_scope(body.scope.as_deref());
    let started = Instant::now();
    let outcome = state.youtube.search(query, 10).await?;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    record_api_audit(
        &state,
        "api.queue",
        scope,
        query,
        &outcome.tracks,
        if outcome.tracks.is_empty() {
            "not_found"
        } else {
            "queued"
        },
        duration_ms,
    );
    if outcome.tracks.is_empty() {
        return Err(AppError::not_found(format!("no YouTube results for '{query}'")).into());
    }
    let to_add = if outcome.is_playlist {
        outcome.tracks.as_slice()
    } else {
        &outcome.tracks[..1]
    };
    let items = state.store.enqueue(scope, to_add, Some("api"))?;
    Ok((
        StatusCode::OK,
        Json(QueueListResponse {
            scope_id: scope.to_string(),
            items,
        }),
    ))
}

pub async fn clear_queue(
    State(state): State<AppState>,
    Query(params): Query<ScopeQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let scope = resolve_scope(params.scope.as_deref());
    let cleared = state.store.clear_queue(scope)?;
    Ok((
        StatusCode::OK,
        Json(QueueClearResponse {
            scope_id: scope.to_string(),
            cleared,
        }),
    ))
}

pub async fn search_youtube(
    State(state): State<AppState>,
    Query(params): Query<SearchQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let query = params.q.trim();
    if query.is_empty() {
        return Err(AppError::validation("q parameter must not be empty").into());
    }
    let limit = params.limit.unwrap_or(5).clamp(1, 20);
    let outcome = state.youtube.search(query, limit).await?;

    let (resolved_stream, signed_stream_url) = if params.resolve_stream {
        if let Some(first) = outcome.tracks.first() {
            let resolved = state.youtube.resolve_stream(&first.video_id).await?;
            let token = state.signer.sign(&first.video_id)?;
            let url = state.config.stream_url_for_token(&token);
            (Some(resolved), Some(url))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    Ok((
        StatusCode::OK,
        Json(SearchResponse {
            query: query.to_string(),
            is_playlist: outcome.is_playlist,
            tracks: outcome.tracks,
            resolved_stream,
            signed_stream_url,
        }),
    ))
}

pub async fn list_audits(
    State(state): State<AppState>,
    Query(params): Query<AuditQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let limit = params.limit.unwrap_or(20).clamp(1, 200);
    let audits = state.store.list_search_audits(limit)?;
    Ok((StatusCode::OK, Json(AuditsResponse { audits })))
}

fn record_api_audit(
    state: &AppState,
    intent: &str,
    scope_id: &str,
    raw_query: &str,
    tracks: &[Track],
    outcome: &str,
    duration_ms: u64,
) {
    let normalized = normalize_voice_query(raw_query);
    let chosen = tracks.first().cloned();
    let candidates: Vec<AuditCandidate> = tracks.iter().take(5).map(AuditCandidate::from).collect();
    info!(
        source = "api",
        intent,
        raw_query,
        normalized_query = %normalized,
        outcome,
        candidate_count = tracks.len(),
        chosen_video_id = chosen.as_ref().map(|t| t.video_id.as_str()),
        chosen_title = chosen.as_ref().map(|t| t.title.as_str()),
        duration_ms,
        "processed API YouTube search"
    );
    let _ = state.store.record_search_audit(&SearchAuditInput {
        source: "api".to_string(),
        intent: Some(intent.to_string()),
        scope_id: scope_id.to_string(),
        locale: Some(format!(
            "{}-{}",
            state.config.yt_search_lang, state.config.yt_search_region
        )),
        search_lang: Some(state.config.yt_search_lang.clone()),
        search_region: Some(state.config.yt_search_region.clone()),
        raw_query: raw_query.to_string(),
        normalized_query: normalized,
        outcome: outcome.to_string(),
        chosen_track: chosen,
        candidates,
        error_message: None,
        duration_ms,
    });
}

fn resolve_scope(raw: Option<&str>) -> &str {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SCOPE)
}
