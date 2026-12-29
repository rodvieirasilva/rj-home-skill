use std::collections::HashMap;
use std::process::Stdio;

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::stream;
use rj_home_core::AppError;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdout, Command};
use tracing::warn;

const STREAM_CHUNK_BYTES: usize = 16 * 1024;
const MAX_STDERR_BYTES: usize = 2048;

struct ChildStreamState {
    child: Child,
    stdout: ChildStdout,
    stderr_task: Option<tokio::task::JoinHandle<String>>,
    label: &'static str,
    buf: Vec<u8>,
}

/// Convert a spawned child process into an HTTP `Body` that owns the `Child` directly.
/// Dropping the HTTP response body (e.g., on client disconnect) immediately drops `Child`,
/// triggering `kill_on_drop(true)` and preventing orphan `ffmpeg`/`yt-dlp` processes.
fn body_from_child(mut child: Child, label: &'static str) -> Result<Body, AppError> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal(format!("{label} stdout not captured")))?;
    let mut stderr = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr {
            let mut limited = pipe.take(MAX_STDERR_BYTES as u64);
            let _ = limited.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).trim().to_string()
    });

    let state = ChildStreamState {
        child,
        stdout,
        stderr_task: Some(stderr_task),
        label,
        buf: vec![0_u8; STREAM_CHUNK_BYTES],
    };

    let byte_stream = stream::unfold(state, |mut st| async move {
        match st.stdout.read(&mut st.buf).await {
            Ok(0) => {
                let exit = st.child.wait().await;
                if let Some(task) = st.stderr_task.take() {
                    if !exit.as_ref().is_ok_and(std::process::ExitStatus::success) {
                        let err_msg = task.await.unwrap_or_default();
                        warn!(
                            process = st.label,
                            exit = ?exit.ok().and_then(|s| s.code()),
                            stderr = %err_msg,
                            "fallback stream subprocess exited with non-zero status"
                        );
                    }
                }
                None
            }
            Ok(n) => {
                let chunk = Bytes::copy_from_slice(&st.buf[..n]);
                Some((Ok::<Bytes, std::io::Error>(chunk), st))
            }
            Err(err) => Some((Err(err), st)),
        }
    });

    Ok(Body::from_stream(byte_stream))
}

pub(crate) fn stream_via_ffmpeg(
    ffmpeg_bin: &str,
    upstream_url: &str,
    http_headers: &HashMap<String, String>,
) -> Result<Response, AppError> {
    let mut args = vec![
        "-nostdin".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
    ];

    let mut header_lines = String::new();
    for (k, v) in http_headers {
        let key_clean = k.replace(['\r', '\n'], "");
        let val_clean = v.replace(['\r', '\n'], "");
        if key_clean.eq_ignore_ascii_case("user-agent") {
            args.push("-user_agent".to_string());
            args.push(val_clean);
        } else {
            header_lines.push_str(&key_clean);
            header_lines.push_str(": ");
            header_lines.push_str(&val_clean);
            header_lines.push_str("\r\n");
        }
    }
    if !header_lines.is_empty() {
        args.push("-headers".to_string());
        args.push(header_lines);
    }

    args.extend([
        "-i".to_string(),
        upstream_url.to_string(),
        "-vn".to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
        "-b:a".to_string(),
        "128k".to_string(),
        "-f".to_string(),
        "adts".to_string(),
        "pipe:1".to_string(),
    ]);

    let child = Command::new(ffmpeg_bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AppError::upstream(format!("failed to spawn {ffmpeg_bin}: {e}")))?;

    let body = body_from_child(child, "ffmpeg")?;
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .body(body)
        .map_err(|e| AppError::internal(format!("failed to build ffmpeg response: {e}")))?;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/aac"));
    Ok(resp)
}

pub(crate) fn stream_via_yt_dlp(
    yt_dlp_bin: &str,
    common_args: &[String],
    video_id: &str,
    content_type: &str,
) -> Result<Response, AppError> {
    let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
    let mut args = vec![
        "--no-playlist".to_string(),
        "--no-warnings".to_string(),
        "--quiet".to_string(),
    ];
    args.extend_from_slice(common_args);
    args.extend([
        "-f".to_string(),
        "bestaudio[ext=m4a]/140".to_string(),
        "-o".to_string(),
        "-".to_string(),
        watch_url,
    ]);

    let child = Command::new(yt_dlp_bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AppError::upstream(format!("failed to spawn {yt_dlp_bin}: {e}")))?;

    let body = body_from_child(child, "yt-dlp")?;
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .body(body)
        .map_err(|e| AppError::internal(format!("failed to build yt-dlp stream response: {e}")))?;
    let ct = HeaderValue::from_str(content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("audio/mp4"));
    resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    Ok(resp)
}

pub(crate) fn head_fallback_response(
    content_type: &str,
    content_length: Option<u64>,
) -> Result<Response, AppError> {
    let mut b = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes");
    if let Some(len) = content_length {
        b = b.header(header::CONTENT_LENGTH, len.to_string());
    }
    b.body(Body::empty())
        .map_err(|err| AppError::internal(format!("head fallback error: {err}")))
}
