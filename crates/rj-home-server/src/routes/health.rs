use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::state::AppState;

pub async fn healthz(State(state): State<AppState>) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "service": state.build_info.name,
            "version": state.build_info.version,
        })),
    )
}

pub async fn readyz(State(state): State<AppState>) -> impl IntoResponse {
    let db_ok = state.store.health_check().is_ok();
    let yt_dlp_version = state.youtube.check_available().await.ok();
    let yt_ok = yt_dlp_version.is_some();

    let all_ok = db_ok && yt_ok;
    let status = if all_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };

    let alexa_skill_status = if !state.config.alexa_verify_requests {
        "verification_disabled_dev"
    } else if state.config.alexa_skill_id.is_some() {
        "configured"
    } else {
        "not_configured_fail_closed"
    };

    (
        status,
        Json(json!({
            "status": if all_ok { "ready" } else { "degraded" },
            "checks": {
                "sqlite": if db_ok { "ok" } else { "error" },
                "yt_dlp": yt_dlp_version.unwrap_or_else(|| "unavailable".to_string()),
                "alexa_skill_id": alexa_skill_status,
                "waxum": if state.whatsapp.is_some() { "configured" } else { "not_configured" },
            },
            "modules": state.registry.module_names(),
        })),
    )
}

pub async fn version(State(state): State<AppState>) -> impl IntoResponse {
    (StatusCode::OK, Json((*state.build_info).clone()))
}

pub async fn metrics(State(state): State<AppState>) -> Response {
    let body = state.metrics.render_prometheus();
    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    resp
}

pub async fn statlite_metrics(State(state): State<AppState>) -> impl IntoResponse {
    let db_status = if state.store.health_check().is_ok() {
        "UP"
    } else {
        "DOWN"
    };
    let report = state.metrics.statlite_snapshot(Some(db_status));
    (StatusCode::OK, Json(report))
}
