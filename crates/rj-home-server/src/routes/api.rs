use std::time::Instant;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use rj_home_core::modules::music::seek::clamp_offset_to_track;
use rj_home_core::playback::store::DEFAULT_SCOPE;
use rj_home_core::playback::{AuditCandidate, SearchAuditInput, Track};
use rj_home_core::stream::is_valid_video_id;
use rj_home_core::youtube::normalize_voice_query;
use rj_home_core::AppError;
use tracing::info;

use crate::error::ApiError;
pub use crate::routes::api_types::{
    AuditQuery, AuditsResponse, PlayRequest, PlayResponse, QueueAddRequest, QueueClearResponse,
    QueueListResponse, ScopeQuery, ScopesResponse, SearchQuery, SearchResponse, SeekRequest,
    SeekResponse, StatusResponse, WhatsAppSendRequest,
};
use crate::state::AppState;

pub async fn get_status(
    State(state): State<AppState>,
    Query(params): Query<ScopeQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let scope = resolve_scope(params.scope.as_deref());
    let limit = params.history_limit.unwrap_or(10).clamp(1, 50);
    let mut snapshot = state.store.snapshot(scope, limit)?;
    if params.global_history.unwrap_or(false) {
        snapshot.recent_history = state.store.list_history_all(limit)?;
    }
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

pub async fn list_scopes(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let scopes = state.store.list_scopes()?;
    Ok((
        StatusCode::OK,
        Json(ScopesResponse {
            scopes,
            whatsapp_configured: state.whatsapp.is_some(),
        }),
    ))
}

pub async fn seek_playback(
    State(state): State<AppState>,
    Json(body): Json<SeekRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let scope = resolve_scope(body.scope.as_deref());
    let mut playback = state.store.get_state(scope)?;
    let Some(ref track) = playback.current_track else {
        return Err(AppError::not_found("nothing is currently loaded for this scope").into());
    };
    let raw_target_ms = if let Some(pos_secs) = body.position_secs {
        pos_secs.saturating_mul(1000)
    } else if let Some(delta_secs) = body.delta_secs {
        if delta_secs >= 0 {
            playback
                .offset_ms
                .saturating_add(delta_secs.unsigned_abs().saturating_mul(1000))
        } else {
            playback
                .offset_ms
                .saturating_sub(delta_secs.unsigned_abs().saturating_mul(1000))
        }
    } else {
        return Err(AppError::validation("provide either delta_secs or position_secs").into());
    };
    playback.offset_ms = clamp_offset_to_track(raw_target_ms, track.duration_secs);
    state.store.save_state(&playback)?;
    Ok((
        StatusCode::OK,
        Json(SeekResponse {
            scope_id: scope.to_string(),
            offset_ms: playback.offset_ms,
            state: playback,
        }),
    ))
}

pub async fn send_whatsapp(
    State(state): State<AppState>,
    Json(body): Json<WhatsAppSendRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let Some(ref sender) = state.whatsapp else {
        return Err(AppError::upstream(
            "WhatsApp (waxum) is not configured; set WAXUM_BASE_URL, WAXUM_TOKEN, and WAXUM_SESSION_ID",
        )
        .into());
    };

    let track = if let Some(vid) = body
        .video_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !is_valid_video_id(vid) {
            return Err(AppError::validation(format!("invalid YouTube video_id: {vid}")).into());
        }
        Track {
            video_id: vid.to_string(),
            title: body
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("YouTube Track")
                .to_string(),
            artist: body
                .artist
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("YouTube")
                .to_string(),
            duration_secs: None,
            thumbnail_url: None,
        }
    } else {
        let scope = resolve_scope(body.scope.as_deref());
        let current = state.store.get_state(scope)?.current_track.or_else(|| {
            state
                .store
                .list_scopes()
                .ok()?
                .into_iter()
                .find_map(|s| state.store.get_state(&s.scope_id).ok()?.current_track)
        });
        current.ok_or_else(|| AppError::not_found("no current track found to share"))?
    };

    let locale = body
        .locale
        .as_deref()
        .unwrap_or(state.config.default_locale.as_str());
    let sent = sender
        .send_track_link(&track, body.to.as_deref(), Some(locale))
        .await?;
    Ok((StatusCode::OK, Json(sent)))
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
