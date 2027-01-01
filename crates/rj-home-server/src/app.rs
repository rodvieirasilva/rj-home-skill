use std::sync::Arc;
use std::time::Instant;

use axum::body::{to_bytes, Body};
use axum::extract::{MatchedPath, Request, State};
use axum::http::{header, HeaderValue, Method};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use rj_home_core::observability::{capture_stacktrace, RequestContext};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tracing::{info_span, Instrument};

use crate::error::RequestErrorDetails;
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

    let request_id_header = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok());
    let traceparent_header = req
        .headers()
        .get("traceparent")
        .and_then(|v| v.to_str().ok());
    let RequestContext {
        request_id,
        trace_id,
        span_id,
    } = RequestContext::from_headers(request_id_header, traceparent_header);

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
        span_id = %span_id,
        method = %method,
        route = %route,
        endpoint = %route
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

    let error_details = response.extensions().get::<RequestErrorDetails>().cloned();
    log_request_completed(&RequestLogRecord {
        request_id: &request_id,
        trace_id: &trace_id,
        span_id: &span_id,
        method: &method,
        route: &route,
        status,
        duration_ms,
        error_details: error_details.as_ref(),
    });

    response
}

struct RequestLogRecord<'a> {
    request_id: &'a str,
    trace_id: &'a str,
    span_id: &'a str,
    method: &'a str,
    route: &'a str,
    status: u16,
    duration_ms: f64,
    error_details: Option<&'a RequestErrorDetails>,
}

fn log_request_completed(record: &RequestLogRecord<'_>) {
    let synthesized;
    let error_details = if let Some(details) = record.error_details {
        Some(details)
    } else if record.status >= 400 {
        synthesized = RequestErrorDetails {
            exception_type: "HttpStatusError".to_string(),
            exception_message: format!(
                "{} {}: status {}",
                record.method, record.route, record.status
            ),
            exception_stacktrace: capture_stacktrace(),
        };
        Some(&synthesized)
    } else {
        None
    };

    if let Some(details) = error_details {
        if record.status >= 500 {
            tracing::error!(
                event_name = "exception",
                request_id = %record.request_id,
                trace_id = %record.trace_id,
                span_id = %record.span_id,
                endpoint = %record.route,
                http_method = %record.method,
                http_status = record.status,
                method = %record.method,
                route = %record.route,
                status = record.status,
                duration_ms = record.duration_ms,
                exception.type = %details.exception_type,
                exception.message = %details.exception_message,
                exception.stacktrace = %details.exception_stacktrace,
                "request completed"
            );
        } else {
            tracing::warn!(
                event_name = "exception",
                request_id = %record.request_id,
                trace_id = %record.trace_id,
                span_id = %record.span_id,
                endpoint = %record.route,
                http_method = %record.method,
                http_status = record.status,
                method = %record.method,
                route = %record.route,
                status = record.status,
                duration_ms = record.duration_ms,
                exception.type = %details.exception_type,
                exception.message = %details.exception_message,
                exception.stacktrace = %details.exception_stacktrace,
                "request completed"
            );
        }
    } else {
        tracing::info!(
            event_name = "http.request",
            request_id = %record.request_id,
            trace_id = %record.trace_id,
            span_id = %record.span_id,
            endpoint = %record.route,
            http_method = %record.method,
            http_status = record.status,
            method = %record.method,
            route = %record.route,
            status = record.status,
            duration_ms = record.duration_ms,
            "request completed"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::Value;
    use tracing_subscriber::fmt::MakeWriter;

    use super::*;

    #[derive(Clone)]
    struct BufferWriter(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for BufferWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for BufferWriter {
        type Writer = BufferWriter;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn capture_logs(run: impl FnOnce()) -> Vec<Value> {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = BufferWriter(buffer.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(writer)
            .json()
            .flatten_event(true)
            .finish();
        tracing::subscriber::with_default(subscriber, run);
        let bytes = buffer.lock().unwrap().clone();
        String::from_utf8(bytes)
            .expect("utf-8 log output")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("valid JSON line"))
            .collect()
    }

    fn record<'a>(
        request_id: &'a str,
        status: u16,
        error_details: Option<&'a RequestErrorDetails>,
    ) -> RequestLogRecord<'a> {
        RequestLogRecord {
            request_id,
            trace_id: "4bf92f3577b34da6a3ce929d0e0e4736",
            span_id: "00f067aa0ba902b7",
            method: "GET",
            route: "/healthz",
            status,
            duration_ms: 1.25,
            error_details,
        }
    }

    #[test]
    fn request_log_info_carries_full_request_context() {
        let records = capture_logs(|| log_request_completed(&record("req-1", 200, None)));
        assert_eq!(records.len(), 1);
        let log = &records[0];
        assert_eq!(log["level"], Value::String("INFO".into()));
        assert_eq!(log["message"], Value::String("request completed".into()));
        assert_eq!(log["event_name"], Value::String("http.request".into()));
        assert_eq!(log["request_id"], Value::String("req-1".into()));
        assert_eq!(
            log["trace_id"],
            Value::String("4bf92f3577b34da6a3ce929d0e0e4736".into())
        );
        assert_eq!(log["span_id"], Value::String("00f067aa0ba902b7".into()));
        assert_eq!(log["endpoint"], Value::String("/healthz".into()));
        assert_eq!(log["http_method"], Value::String("GET".into()));
        assert_eq!(log["http_status"], Value::from(200_u64));
        assert_eq!(log["method"], Value::String("GET".into()));
        assert_eq!(log["route"], Value::String("/healthz".into()));
        assert_eq!(log["status"], Value::from(200_u64));
        assert_eq!(log["duration_ms"], Value::from(1.25_f64));
        assert!(log.get("exception.type").is_none());
    }

    #[test]
    fn request_log_warn_uses_provided_exception_details() {
        let details = RequestErrorDetails {
            exception_type: "rj_home_core::error::AppError".into(),
            exception_message: "validation error: bad input".into(),
            exception_stacktrace: "stack frame".into(),
        };
        let records = capture_logs(|| log_request_completed(&record("req-2", 400, Some(&details))));
        assert_eq!(records.len(), 1);
        let log = &records[0];
        assert_eq!(log["level"], Value::String("WARN".into()));
        assert_eq!(log["event_name"], Value::String("exception".into()));
        assert_eq!(
            log["exception.type"],
            Value::String("rj_home_core::error::AppError".into())
        );
        assert_eq!(
            log["exception.message"],
            Value::String("validation error: bad input".into())
        );
        assert_eq!(
            log["exception.stacktrace"],
            Value::String("stack frame".into())
        );
    }

    #[test]
    fn request_log_error_synthesizes_exception_without_handler_details() {
        let records = capture_logs(|| log_request_completed(&record("req-3", 500, None)));
        assert_eq!(records.len(), 1);
        let log = &records[0];
        assert_eq!(log["level"], Value::String("ERROR".into()));
        assert_eq!(log["event_name"], Value::String("exception".into()));
        assert_eq!(
            log["exception.type"],
            Value::String("HttpStatusError".into())
        );
        assert!(log["exception.message"]
            .as_str()
            .unwrap()
            .contains("status 500"));
        assert_ne!(log["exception.stacktrace"].as_str().unwrap(), "");
    }
}
