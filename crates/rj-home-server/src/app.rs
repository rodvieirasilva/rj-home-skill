use std::time::Instant;

use axum::extract::{MatchedPath, Request, State};
use axum::http::{header, HeaderValue};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use tower_http::limit::RequestBodyLimitLayer;
use tracing::{info, info_span, Instrument};
use uuid::Uuid;

use crate::routes;
use crate::state::AppState;

const MAX_REQUEST_BODY_BYTES: usize = 512 * 1024;

/// Build the Axum router honoring the strict public/private path contract:
/// - Public (via Funnel / LAN Caddy): `POST /alexa`, `GET|HEAD /alexa/stream/{token}`
/// - Private (never mounted under `/alexa/*`): `/healthz`, `/readyz`, `/version`, `/metrics`,
///   `/openapi.json`, `/docs`, `/llms.txt`, `/api/v1/*`, `/api/*`, `/mcp`.
pub fn build_router(state: AppState) -> Router {
    let api_routes = Router::new()
        .route("/status", get(routes::api::get_status))
        .route("/play", post(routes::api::play_now))
        .route(
            "/queue",
            get(routes::api::list_queue)
                .post(routes::api::add_queue)
                .delete(routes::api::clear_queue),
        )
        .route("/search", get(routes::api::search_youtube))
        .route("/audits", get(routes::api::list_audits))
        .route("/playlists", get(routes::playlists::list_playlists))
        .route(
            "/playlists/{name}",
            get(routes::playlists::get_playlist).delete(routes::playlists::delete_playlist),
        )
        .route(
            "/playlists/{name}/tracks",
            post(routes::playlists::add_playlist_tracks),
        )
        .route(
            "/playlists/{name}/tracks/{video_id}",
            axum::routing::delete(routes::playlists::remove_playlist_track),
        )
        .route(
            "/playlists/{name}/play",
            post(routes::playlists::play_playlist),
        );

    Router::new()
        // Public Alexa surface
        .route("/alexa", post(routes::alexa::alexa_webhook))
        .route(
            "/alexa/stream/{token}",
            get(routes::alexa::stream_audio).head(routes::alexa::stream_audio),
        )
        // Private operational & docs surface
        .route("/healthz", get(routes::health::healthz))
        .route("/readyz", get(routes::health::readyz))
        .route("/version", get(routes::health::version))
        .route("/metrics", get(routes::health::metrics))
        .route("/openapi.json", get(routes::docs::openapi_json))
        .route("/docs", get(routes::docs::swagger_ui))
        .route("/llms.txt", get(routes::docs::llms_txt))
        .route("/mcp", post(routes::mcp::mcp_endpoint))
        // Private REST API (explicitly versioned + /api alias)
        .nest("/api/v1", api_routes.clone())
        .nest("/api", api_routes)
        .layer(RequestBodyLimitLayer::new(MAX_REQUEST_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            mdc_and_metrics_middleware,
        ))
        .with_state(state)
}

async fn mdc_and_metrics_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    state.metrics.inc_in_flight();

    let request_id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| Uuid::new_v4().to_string(), ToOwned::to_owned);

    let trace_id = req
        .headers()
        .get("traceparent")
        .and_then(|v| v.to_str().ok())
        .map_or_else(|| request_id.clone(), ToOwned::to_owned);

    if let Ok(val) = HeaderValue::from_str(&request_id) {
        req.headers_mut().insert("x-request-id", val);
    }

    let method = req.method().as_str().to_string();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_string(), |m| m.as_str().to_string());

    let span = info_span!(
        "http_request",
        request_id = %request_id,
        trace_id = %trace_id,
        method = %method,
        route = %route
    );

    let mut response = next.run(req).instrument(span).await;
    let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    let status = response.status().as_u16();

    state.metrics.dec_in_flight();
    state
        .metrics
        .observe_http(&method, &route, status, duration_ms);

    if let Ok(val) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-request-id", val);
    }
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );

    info!(
        request_id = %request_id,
        trace_id = %trace_id,
        method = %method,
        route = %route,
        status = status,
        duration_ms = format_args!("{duration_ms:.2}"),
        "request completed"
    );

    response
}
