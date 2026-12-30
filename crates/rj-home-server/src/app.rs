use std::sync::Arc;
use std::time::Instant;

use axum::body::{to_bytes, Body};
use axum::extract::{MatchedPath, Request, State};
use axum::http::{header, HeaderValue, Method};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tracing::{info, info_span, Instrument};
use uuid::Uuid;

use crate::metrics::Metrics;
use crate::routes;
use crate::state::AppState;
use crate::statlite::{is_statlite_scrape_path, STATLITE_METRICS_PATH};

const MAX_REQUEST_BODY_BYTES: usize = 512 * 1024;
const MAX_PROBLEM_BODY_BYTES: usize = 64 * 1024;

struct InFlightGuard {
    metrics: Arc<Metrics>,
}

impl InFlightGuard {
    fn enter(metrics: Arc<Metrics>) -> Self {
        metrics.inc_in_flight();
        Self { metrics }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.metrics.dec_in_flight();
    }
}

fn build_cors_layer() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin: &HeaderValue, _| {
            origin.to_str().is_ok_and(|s| {
                url::Url::parse(s)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                    .is_some_and(|h| {
                        h == "localhost"
                            || h == "127.0.0.1"
                            || h == "::1"
                            || h.ends_with(".home.arpa")
                            || h.ends_with(".ts.net")
                            || h.rsplit('.').next() == Some("local")
                    })
            })
        }))
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::HEAD])
        .allow_headers([header::CONTENT_TYPE, header::ACCEPT])
}

/// Build the Axum router honoring the strict public/private path contract:
/// - Public (via Funnel / LAN Caddy): `POST /alexa`, `GET|HEAD /alexa/stream/{token}`
/// - Private (never mounted under `/alexa/*`): `/healthz`, `/readyz`, `/version`, `/metrics`,
///   `/statlite/metrics`, `/openapi.json`, `/docs`, `/llms.txt`, `/api/v1/*`, `/api/*`, `/mcp`.
pub fn build_router(state: AppState) -> Router {
    let api_routes = Router::new()
        .route("/status", get(routes::api::get_status))
        .route("/scopes", get(routes::api::list_scopes))
        .route("/play", post(routes::api::play_now))
        .route("/seek", post(routes::api::seek_playback))
        .route("/whatsapp/send", post(routes::api::send_whatsapp))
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
        // Private operational, embedded React Web UI & docs surface (NEVER under /alexa/*)
        .route("/", get(routes::static_assets::serve_index))
        .route("/ui", get(routes::static_assets::serve_index))
        .route(
            "/assets/{*path}",
            get(routes::static_assets::serve_static_asset),
        )
        .route(
            "/favicon.svg",
            get(routes::static_assets::serve_static_asset),
        )
        .route(
            "/manifest.webmanifest",
            get(routes::static_assets::serve_static_asset),
        )
        .route(
            "/robots.txt",
            get(routes::static_assets::serve_static_asset),
        )
        .route("/healthz", get(routes::health::healthz))
        .route("/readyz", get(routes::health::readyz))
        .route("/version", get(routes::health::version))
        .route("/metrics", get(routes::health::metrics))
        .route(STATLITE_METRICS_PATH, get(routes::health::statlite_metrics))
        .route("/openapi.json", get(routes::docs::openapi_json))
        .route("/docs", get(routes::docs::swagger_ui))
        .route("/llms.txt", get(routes::docs::llms_txt))
        .route("/mcp", post(routes::mcp::mcp_endpoint))
        // Private REST API (explicitly versioned + /api alias)
        .nest("/api/v1", api_routes.clone())
        .nest("/api", api_routes)
        .layer(build_cors_layer())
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
    let _in_flight_guard = InFlightGuard::enter(state.metrics.clone());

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
    let is_statlite_scrape = is_statlite_scrape_path(req.uri().path());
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
    let elapsed = started.elapsed();
    let duration_ms = elapsed.as_secs_f64() * 1000.0;
    let status = response.status().as_u16();

    // Ensure every RFC 9457 `application/problem+json` response includes `request_id`.
    let is_problem = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("application/problem+json"));
    if is_problem {
        let (mut parts, body) = response.into_parts();
        if let Ok(bytes) = to_bytes(body, MAX_PROBLEM_BODY_BYTES).await {
            if let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(obj) = json.as_object_mut() {
                    obj.entry("request_id".to_string())
                        .or_insert_with(|| serde_json::Value::String(request_id.clone()));
                }
                if let Ok(patched) = serde_json::to_vec(&json) {
                    parts.headers.remove(header::CONTENT_LENGTH);
                    response = Response::from_parts(parts, Body::from(patched));
                } else {
                    response = Response::from_parts(parts, Body::from(bytes));
                }
            } else {
                response = Response::from_parts(parts, Body::from(bytes));
            }
        } else {
            response = Response::from_parts(parts, Body::empty());
        }
    }

    state
        .metrics
        .observe_http(&method, &route, status, duration_ms);
    if !is_statlite_scrape {
        state.metrics.observe_statlite(status, elapsed);
    }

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
