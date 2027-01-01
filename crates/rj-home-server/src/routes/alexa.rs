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
use tracing::{info, warn};

use crate::error::ApiError;
use crate::routes::stream_fallback::{
    head_fallback_response, stream_via_ffmpeg, stream_via_yt_dlp,
};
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
        rj_home_core::log_exception!(warn, err, "Alexa request verification rejected");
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
        has_session = envelope.session.is_some(),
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

    // Only serve the live pre-warmed pipe when no Range header was requested, so explicit Range
    // requests (including `bytes=0-` or mid-track seeks) receive proper 206 Partial Content headers.
    if method == Method::GET && !headers.contains_key(header::RANGE) {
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

    let mut resolved = state
        .youtube
        .resolve_stream(&claims.video_id)
        .await
        .map_err(|err| {
            state.metrics.inc_stream_error();
            ApiError::new(err, request_id.clone())
        })?;

    if resolved.requires_transcode && method == Method::GET {
        state.metrics.inc_stream_fallback("ffmpeg");
        return stream_via_ffmpeg(
            &state.config.ffmpeg_bin,
            &resolved.url,
            &resolved.http_headers,
        )
        .map_err(|err| {
            state.metrics.inc_stream_error();
            ApiError::new(err, request_id)
        });
    }

    let common_args = state.config.yt_dlp_common_args();
    let send_upstream = |url: &str, hdrs: &std::collections::HashMap<String, String>| {
        let mut req = if method == Method::HEAD {
            state.http_client.head(url)
        } else {
            let mut r = state.http_client.get(url);
            if let Some(range) = headers.get(header::RANGE) {
                r = r.header(header::RANGE, range);
            }
            r
        };
        for (k, v) in hdrs {
            req = req.header(k.as_str(), v.as_str());
        }
        req.send()
    };

    let mut upstream_resp = match send_upstream(&resolved.url, &resolved.http_headers).await {
        Ok(resp) => resp,
        Err(e) => {
            let is_timeout = e.is_timeout();
            let is_connect = e.is_connect();
            let upstream_error = e.without_url();
            rj_home_core::log_exception!(
                warn,
                upstream_error,
                video_id = %claims.video_id,
                upstream = %scrub_url(&resolved.url),
                is_timeout,
                is_connect,
                "upstream audio fetch failed; falling back to yt-dlp direct pipe"
            );
            if method == Method::HEAD {
                return head_fallback_response(&resolved.content_type, resolved.content_length)
                    .map_err(|err| ApiError::new(err, request_id));
            }
            state.metrics.inc_stream_fallback("yt_dlp_error");
            return stream_via_yt_dlp(
                &state.config.yt_dlp_bin,
                &common_args,
                &claims.video_id,
                &resolved.content_type,
            )
            .map_err(|err| {
                state.metrics.inc_stream_error();
                ApiError::new(err, request_id)
            });
        }
    };

    let mut status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if status == StatusCode::FORBIDDEN {
        // Invalidate potentially stale cached URL and retry fresh resolution once before piping.
        state.youtube.invalidate_stream(&claims.video_id).await;
        if let Ok(fresh) = state.youtube.resolve_stream(&claims.video_id).await {
            if fresh.url != resolved.url {
                resolved = fresh;
                if let Ok(retry_resp) = send_upstream(&resolved.url, &resolved.http_headers).await {
                    status = StatusCode::from_u16(retry_resp.status().as_u16())
                        .unwrap_or(StatusCode::BAD_GATEWAY);
                    upstream_resp = retry_resp;
                }
            }
        }
    }
    if status == StatusCode::FORBIDDEN {
        if method == Method::HEAD {
            return head_fallback_response(&resolved.content_type, resolved.content_length)
                .map_err(|err| ApiError::new(err, request_id));
        }
        warn!(
            video_id = %claims.video_id,
            "upstream audio returned 403 Forbidden; falling back to yt-dlp direct pipe"
        );
        state.metrics.inc_stream_fallback("yt_dlp_403");
        return stream_via_yt_dlp(
            &state.config.yt_dlp_bin,
            &common_args,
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

fn header_str(headers: &HeaderMap, key: &str) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}
