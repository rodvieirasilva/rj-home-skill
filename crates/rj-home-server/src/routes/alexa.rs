use std::process::Stdio;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use futures_util::stream;
use rj_home_core::alexa::{AlexaRequestEnvelope, VerificationHeaders};
use rj_home_core::observability::scrub_url;
use rj_home_core::AppError;
use tokio::process::Command;
use tokio_util::io::ReaderStream;
use tracing::{info, warn};

use crate::error::ApiError;
use crate::state::AppState;

/// `POST /alexa` — Public Amazon Alexa Custom Skill webhook.
pub async fn alexa_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let request_id = header_str(&headers, "x-request-id");

    let envelope: AlexaRequestEnvelope = serde_json::from_slice(&raw_body).map_err(|e| {
        ApiError::new(
            AppError::validation(format!("invalid Alexa JSON payload: {e}")),
            request_id.clone(),
        )
    })?;

    let verify_headers = VerificationHeaders {
        cert_chain_url: header_str(&headers, "signaturecertchainurl"),
        signature: header_str(&headers, "signature"),
        signature_256: header_str(&headers, "signature-256"),
    };

    if let Err(err) = state
        .verifier
        .verify(&verify_headers, &raw_body, &envelope)
        .await
    {
        state.metrics.inc_alexa_verification_failure();
        warn!(error = %err, "Alexa request verification rejected");
        return Err(ApiError::new(err, request_id));
    }

    let metric_label = envelope
        .request
        .intent
        .as_ref()
        .map_or(envelope.request.request_type.as_str(), |i| i.name.as_str());
    state.metrics.inc_alexa_request(metric_label);

    let slots_summary: Vec<String> = envelope.request.intent.as_ref().map_or_default(|intent| {
        let mut pairs: Vec<String> = intent
            .slots
            .iter()
            .filter_map(|(k, v)| {
                v.value
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|val| format!("{k}={val:?}"))
            })
            .collect();
        pairs.sort();
        pairs
    });

    info!(
        request_type = %envelope.request.request_type,
        intent = ?envelope.request.intent.as_ref().map(|i| i.name.as_str()),
        slots = ?slots_summary,
        locale = ?envelope.request.locale,
        scope_id = %envelope.scope_id(),
        "handling verified Alexa request"
    );

    let response = state
        .registry
        .dispatch(&envelope)
        .await
        .map_err(|e| ApiError::new(e, request_id))?;

    Ok((StatusCode::OK, Json(response)))
}

/// `GET` / `HEAD /alexa/stream/{token}` — HMAC-signed YouTube audio stream proxy with HTTP Range support.
pub async fn stream_audio(
    State(state): State<AppState>,
    method: Method,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let request_id = header_str(&headers, "x-request-id");
    state.metrics.inc_stream_request();

    let claims = state.signer.verify(&token).map_err(|err| {
        state.metrics.inc_stream_error();
        ApiError::new(err, request_id.clone())
    })?;

    // Fast path: if a live pre-warmed yt-dlp stream is ready and this is a fresh GET playback
    // (no non-zero Range seek), hand the stream directly to the Echo in <1 ms!
    let is_fresh_start = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|r| r.trim() == "bytes=0-");
    if method == Method::GET && is_fresh_start {
        if let Some(rx) = state.prewarmer.take(&claims.video_id).await {
            info!(
                video_id = %claims.video_id,
                "serving pre-warmed YouTube audio stream"
            );
            let byte_stream =
                stream::unfold(
                    rx,
                    |mut r| async move { r.recv().await.map(|item| (item, r)) },
                );
            let mut resp = Response::builder()
                .status(StatusCode::OK)
                .body(Body::from_stream(byte_stream))
                .map_err(|e| {
                    state.metrics.inc_stream_error();
                    ApiError::new(
                        AppError::internal(format!("prewarm response error: {e}")),
                        request_id,
                    )
                })?;
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/mp4"));
            return Ok(resp);
        }
    }

    let resolved = state
        .youtube
        .resolve_stream(&claims.video_id)
        .await
        .map_err(|err| {
            state.metrics.inc_stream_error();
            ApiError::new(err, request_id.clone())
        })?;

    if resolved.requires_transcode && method == Method::GET {
        return stream_via_ffmpeg(&state.config.ffmpeg_bin, &resolved.url).map_err(|err| {
            state.metrics.inc_stream_error();
            ApiError::new(err, request_id)
        });
    }

    let mut upstream_req = if method == Method::HEAD {
        state.http_client.head(&resolved.url)
    } else {
        let mut req = state.http_client.get(&resolved.url);
        if let Some(range) = headers.get(header::RANGE) {
            req = req.header(header::RANGE, range);
        }
        req
    };
    for (k, v) in &resolved.http_headers {
        upstream_req = upstream_req.header(k.as_str(), v.as_str());
    }

    let upstream_resp = match upstream_req.send().await {
        Ok(resp) => resp,
        Err(e) => {
            warn!(
                video_id = %claims.video_id,
                upstream = %scrub_url(&resolved.url),
                error = %e,
                "upstream audio fetch failed; falling back to yt-dlp direct pipe"
            );
            if method == Method::HEAD {
                let mut b = Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, resolved.content_type.as_str());
                if let Some(len) = resolved.content_length {
                    b = b.header(header::CONTENT_LENGTH, len.to_string());
                }
                return b.body(Body::empty()).map_err(|err| {
                    ApiError::new(
                        AppError::internal(format!("head fallback error: {err}")),
                        request_id,
                    )
                });
            }
            return stream_via_yt_dlp(
                &state.config.yt_dlp_bin,
                &claims.video_id,
                &resolved.content_type,
            )
            .map_err(|err| {
                state.metrics.inc_stream_error();
                ApiError::new(err, request_id)
            });
        }
    };

    let status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if status == StatusCode::FORBIDDEN {
        if method == Method::HEAD {
            let mut b = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, resolved.content_type.as_str());
            if let Some(len) = resolved.content_length {
                b = b.header(header::CONTENT_LENGTH, len.to_string());
            }
            return b.body(Body::empty()).map_err(|e| {
                ApiError::new(
                    AppError::internal(format!("head fallback error: {e}")),
                    request_id,
                )
            });
        }
        warn!(
            video_id = %claims.video_id,
            "upstream audio returned 403 Forbidden; falling back to yt-dlp direct pipe"
        );
        return stream_via_yt_dlp(
            &state.config.yt_dlp_bin,
            &claims.video_id,
            &resolved.content_type,
        )
        .map_err(|err| {
            state.metrics.inc_stream_error();
            ApiError::new(err, request_id)
        });
    }
    if !status.is_success() {
        state.metrics.inc_stream_error();
        return Err(ApiError::new(
            AppError::upstream(format!("upstream audio returned HTTP {status}")),
            request_id,
        ));
    }

    let mut builder = Response::builder().status(status);
    let content_type = upstream_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|ct| ct.starts_with("audio/") || ct.starts_with("application/octet-stream"))
        .unwrap_or(resolved.content_type.as_str());

    builder = builder
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, max-age=300");

    if let Some(len) = upstream_resp.headers().get(header::CONTENT_LENGTH) {
        builder = builder.header(header::CONTENT_LENGTH, len);
    } else if let Some(len) = resolved.content_length {
        if method == Method::HEAD {
            builder = builder.header(header::CONTENT_LENGTH, len.to_string());
        }
    }

    if let Some(content_range) = upstream_resp.headers().get(header::CONTENT_RANGE) {
        builder = builder.header(header::CONTENT_RANGE, content_range);
    }

    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(upstream_resp.bytes_stream())
    };

    builder.body(body).map_err(|e| {
        state.metrics.inc_stream_error();
        ApiError::new(
            AppError::internal(format!("response build error: {e}")),
            request_id,
        )
    })
}

fn stream_via_ffmpeg(ffmpeg_bin: &str, upstream_url: &str) -> Result<Response, AppError> {
    let mut child = Command::new(ffmpeg_bin)
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-i",
            upstream_url,
            "-vn",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-f",
            "adts",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AppError::upstream(format!("failed to spawn {ffmpeg_bin}: {e}")))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("ffmpeg stdout not captured"))?;

    // Keep child alive until stream finishes by moving it into a background waiter task.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    let stream = ReaderStream::new(stdout);
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .body(Body::from_stream(stream))
        .map_err(|e| AppError::internal(format!("failed to build ffmpeg response: {e}")))?;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/aac"));
    Ok(resp)
}

fn stream_via_yt_dlp(
    yt_dlp_bin: &str,
    video_id: &str,
    content_type: &str,
) -> Result<Response, AppError> {
    let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
    let mut child = Command::new(yt_dlp_bin)
        .args([
            "--no-playlist",
            "--no-warnings",
            "--quiet",
            "--force-ipv4",
            "-f",
            "bestaudio[ext=m4a]/140/bestaudio[ext=mp3]/bestaudio",
            "-o",
            "-",
            &watch_url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AppError::upstream(format!("failed to spawn {yt_dlp_bin}: {e}")))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("yt-dlp stdout not captured"))?;

    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    let stream = ReaderStream::new(stdout);
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .body(Body::from_stream(stream))
        .map_err(|e| AppError::internal(format!("failed to build yt-dlp stream response: {e}")))?;
    let ct = HeaderValue::from_str(content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("audio/mp4"));
    resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    Ok(resp)
}

fn header_str(headers: &HeaderMap, key: &str) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}
