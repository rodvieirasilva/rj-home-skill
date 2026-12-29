use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use rj_home_core::modules::music::PreflightStatus;
use rj_home_core::youtube::is_youtube_bot_check_error;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{mpsc, watch, Mutex};
use tracing::{debug, warn};

const PREWARM_TTL: Duration = Duration::from_secs(45);
const MAX_PREWARMED_STREAMS: usize = 4;
const PREWARM_CHANNEL_CHUNKS: usize = 32;
const PREWARM_CHUNK_BYTES: usize = 16 * 1024;
const MAX_STDERR_BYTES: usize = 4096;
const RECENT_ERROR_TTL: Duration = Duration::from_secs(60);
const ALEXA_NATIVE_FORMAT: &str = "bestaudio[ext=m4a]/140";

#[derive(Debug, Clone)]
enum StreamReadiness {
    Warming,
    Ready,
    Failed { reason: String, is_bot_check: bool },
}

struct PrewarmedStream {
    rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
    readiness: watch::Receiver<StreamReadiness>,
    created_at: Instant,
}

#[derive(Debug, Clone)]
struct RecordedError {
    reason: String,
    is_bot_check: bool,
    recorded_at: Instant,
}

/// Live streaming audio pre-warmer that starts `yt-dlp -f bestaudio[ext=m4a]/140 -o -` in the
/// background while Alexa is speaking so the Echo gets the first audio byte immediately.
///
/// Key safety guarantees:
/// - Never exposes a 0-byte stream: waits for the first non-empty audio chunk before marking `Ready`.
/// - Captures `yt-dlp` stderr & exit status, logs failures, and retries once with fallback player
///   clients on YouTube bot checks.
/// - Holds `child` with `kill_on_drop(true)` inside the producer task so TTL eviction or client
///   disconnect immediately terminates `yt-dlp`.
#[derive(Clone)]
pub struct StreamPrewarmer {
    yt_dlp_bin: Option<String>,
    common_args: Arc<Vec<String>>,
    entries: Arc<Mutex<HashMap<String, PrewarmedStream>>>,
    recent_errors: Arc<Mutex<HashMap<String, RecordedError>>>,
    last_bot_check: Arc<Mutex<Option<RecordedError>>>,
}

impl StreamPrewarmer {
    pub fn new(yt_dlp_bin: impl Into<String>) -> Self {
        Self::with_args(yt_dlp_bin, Vec::new())
    }

    pub fn with_args(yt_dlp_bin: impl Into<String>, common_args: Vec<String>) -> Self {
        Self {
            yt_dlp_bin: Some(yt_dlp_bin.into()),
            common_args: Arc::new(common_args),
            entries: Arc::new(Mutex::new(HashMap::new())),
            recent_errors: Arc::new(Mutex::new(HashMap::new())),
            last_bot_check: Arc::new(Mutex::new(None)),
        }
    }

    pub fn disabled() -> Self {
        Self {
            yt_dlp_bin: None,
            common_args: Arc::new(Vec::new()),
            entries: Arc::new(Mutex::new(HashMap::new())),
            recent_errors: Arc::new(Mutex::new(HashMap::new())),
            last_bot_check: Arc::new(Mutex::new(None)),
        }
    }

    /// Start pre-warming a YouTube video's M4A/AAC audio stream in the background.
    pub fn prewarm(&self, video_id: String) {
        let this = self.clone();
        tokio::spawn(async move {
            let _ = this.ensure_started(video_id).await;
        });
    }

    /// Start pre-warming and wait up to `timeout` for either the first audio byte (`Ready`)
    /// or a fast failure (`Failed`). Returns `Pending` if still resolving when the budget elapses.
    pub async fn prewarm_and_probe(&self, video_id: String, timeout: Duration) -> PreflightStatus {
        if self.yt_dlp_bin.is_none() || timeout.is_zero() {
            return PreflightStatus::Pending;
        }
        let Some(mut readiness_rx) = self.ensure_started(video_id.clone()).await else {
            return PreflightStatus::Pending;
        };

        let check_current = |state: &StreamReadiness| -> Option<PreflightStatus> {
            match state {
                StreamReadiness::Ready => Some(PreflightStatus::Ready),
                StreamReadiness::Failed {
                    reason,
                    is_bot_check,
                } => Some(PreflightStatus::Failed {
                    reason: reason.clone(),
                    is_bot_check: *is_bot_check,
                }),
                StreamReadiness::Warming => None,
            }
        };

        let initial_done = {
            let state = readiness_rx.borrow();
            check_current(&state)
        };
        if let Some(done) = initial_done {
            if matches!(done, PreflightStatus::Failed { .. }) {
                self.entries.lock().await.remove(&video_id);
            }
            return done;
        }

        let wait_fut = async {
            while readiness_rx.changed().await.is_ok() {
                let maybe_done = {
                    let state = readiness_rx.borrow();
                    check_current(&state)
                };
                if let Some(done) = maybe_done {
                    return done;
                }
            }
            PreflightStatus::Pending
        };

        match tokio::time::timeout(timeout, wait_fut).await {
            Ok(status) => {
                if matches!(status, PreflightStatus::Failed { .. }) {
                    self.entries.lock().await.remove(&video_id);
                }
                status
            }
            Err(_) => PreflightStatus::Pending,
        }
    }

    /// Claim a live pre-warmed stream ONLY if it has produced real audio bytes (never a 0-byte
    /// failed stream). Waits briefly if still warming; returns `None` on failure so the route
    /// falls back cleanly to `resolve_stream`.
    pub async fn take(
        &self,
        video_id: &str,
    ) -> Option<mpsc::Receiver<Result<Bytes, std::io::Error>>> {
        let mut entry = {
            let mut guard = self.entries.lock().await;
            prune_expired(&mut guard);
            guard.remove(video_id)?
        };

        let initial = entry.readiness.borrow().clone();
        let ready = match initial {
            StreamReadiness::Ready => true,
            StreamReadiness::Failed { .. } => false,
            StreamReadiness::Warming => {
                let wait = async {
                    while entry.readiness.changed().await.is_ok() {
                        match entry.readiness.borrow().clone() {
                            StreamReadiness::Ready => return true,
                            StreamReadiness::Failed { .. } => return false,
                            StreamReadiness::Warming => {}
                        }
                    }
                    false
                };
                tokio::time::timeout(Duration::from_secs(3), wait)
                    .await
                    .unwrap_or(false)
            }
        };

        if ready {
            Some(entry.rx)
        } else {
            None
        }
    }

    /// Inspect recent stream failure diagnostics (for `AudioPlayer.PlaybackFailed` logging & loop breaking).
    pub fn last_error_sync(&self, video_id: &str) -> Option<(String, bool)> {
        if let Ok(guard) = self.recent_errors.try_lock() {
            if let Some(err) = guard.get(video_id) {
                if err.recorded_at.elapsed() < RECENT_ERROR_TTL {
                    return Some((err.reason.clone(), err.is_bot_check));
                }
            }
        }
        if let Ok(guard) = self.last_bot_check.try_lock() {
            if let Some(ref err) = *guard {
                if err.recorded_at.elapsed() < RECENT_ERROR_TTL {
                    return Some((err.reason.clone(), err.is_bot_check));
                }
            }
        }
        None
    }

    async fn ensure_started(&self, video_id: String) -> Option<watch::Receiver<StreamReadiness>> {
        let yt_dlp_bin = self.yt_dlp_bin.clone()?;
        {
            let mut guard = self.entries.lock().await;
            prune_expired(&mut guard);
            if let Some(existing) = guard.get(&video_id) {
                if !matches!(*existing.readiness.borrow(), StreamReadiness::Failed { .. }) {
                    return Some(existing.readiness.clone());
                }
                guard.remove(&video_id);
            }
        }

        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(PREWARM_CHANNEL_CHUNKS);
        let (ready_tx, ready_rx) = watch::channel(StreamReadiness::Warming);

        {
            let mut guard = self.entries.lock().await;
            prune_expired(&mut guard);
            while guard.len() >= MAX_PREWARMED_STREAMS {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.created_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                } else {
                    break;
                }
            }
            guard.insert(
                video_id.clone(),
                PrewarmedStream {
                    rx,
                    readiness: ready_rx.clone(),
                    created_at: Instant::now(),
                },
            );
        }

        let common_args = self.common_args.clone();
        let entries = self.entries.clone();
        let recent_errors = self.recent_errors.clone();
        let last_bot_check = self.last_bot_check.clone();
        let vid_for_task = video_id.clone();

        tokio::spawn(async move {
            let outcome = run_prewarm_attempt(
                &yt_dlp_bin,
                &common_args,
                &vid_for_task,
                None,
                &tx,
                &ready_tx,
            )
            .await;

            if let Err(first_err) = outcome {
                if first_err.is_bot_check && !first_err.emitted_any_bytes {
                    warn!(
                        video_id = %vid_for_task,
                        reason = %first_err.reason,
                        "prewarm yt-dlp hit YouTube bot check; retrying with fallback player clients"
                    );
                    let fallback_res = run_prewarm_attempt(
                        &yt_dlp_bin,
                        &common_args,
                        &vid_for_task,
                        Some("youtube:player_client=tv,android_vr,mweb"),
                        &tx,
                        &ready_tx,
                    )
                    .await;
                    if let Err(err2) = fallback_res {
                        record_prewarm_failure(
                            &vid_for_task,
                            &err2,
                            &ready_tx,
                            &recent_errors,
                            &last_bot_check,
                        )
                        .await;
                    }
                } else {
                    record_prewarm_failure(
                        &vid_for_task,
                        &first_err,
                        &ready_tx,
                        &recent_errors,
                        &last_bot_check,
                    )
                    .await;
                }
            }
        });

        let cleanup_entries = entries;
        let cleanup_vid = video_id;
        tokio::spawn(async move {
            tokio::time::sleep(PREWARM_TTL + Duration::from_secs(1)).await;
            let mut guard = cleanup_entries.lock().await;
            if let Some(entry) = guard.get(&cleanup_vid) {
                if entry.created_at.elapsed() >= PREWARM_TTL {
                    guard.remove(&cleanup_vid);
                }
            }
        });

        Some(ready_rx)
    }
}

struct AttemptError {
    reason: String,
    is_bot_check: bool,
    emitted_any_bytes: bool,
}

async fn run_prewarm_attempt(
    yt_dlp_bin: &str,
    common_args: &[String],
    video_id: &str,
    extractor_args: Option<&str>,
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    ready_tx: &watch::Sender<StreamReadiness>,
) -> Result<(), AttemptError> {
    let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
    let mut args = vec![
        "--no-playlist".to_string(),
        "--no-warnings".to_string(),
        "--quiet".to_string(),
    ];
    // On fallback retry, skip --force-ipv4 so IPv6 can bypass IPv4 bot checks.
    for arg in common_args {
        if extractor_args.is_some() && arg == "--force-ipv4" {
            continue;
        }
        args.push(arg.clone());
    }
    if let Some(extra) = extractor_args {
        args.push("--extractor-args".to_string());
        args.push(extra.to_string());
    }
    args.extend([
        "-f".to_string(),
        ALEXA_NATIVE_FORMAT.to_string(),
        "-o".to_string(),
        "-".to_string(),
        watch_url,
    ]);

    let mut child = Command::new(yt_dlp_bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| AttemptError {
            reason: format!("failed to spawn {yt_dlp_bin}: {err}"),
            is_bot_check: false,
            emitted_any_bytes: false,
        })?;

    let mut stdout = child.stdout.take().ok_or_else(|| AttemptError {
        reason: "prewarm yt-dlp stdout unavailable".to_string(),
        is_bot_check: false,
        emitted_any_bytes: false,
    })?;
    let mut stderr = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut err_pipe) = stderr {
            let mut limited = err_pipe.take(MAX_STDERR_BYTES as u64);
            let _ = limited.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).trim().to_string()
    });

    let mut buf = vec![0_u8; PREWARM_CHUNK_BYTES];
    let mut emitted_any_bytes = false;
    let mut consumer_dropped = false;
    loop {
        match stdout.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                if tx
                    .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                    .await
                    .is_err()
                {
                    consumer_dropped = true;
                    break;
                }
                if !emitted_any_bytes {
                    emitted_any_bytes = true;
                    let _ = ready_tx.send(StreamReadiness::Ready);
                }
            }
            Err(err) => {
                let msg = format!("prewarm read error: {err}");
                let _ = tx.send(Err(err)).await;
                return Err(AttemptError {
                    reason: msg,
                    is_bot_check: false,
                    emitted_any_bytes,
                });
            }
        }
    }

    if consumer_dropped {
        let _ = child.kill().await;
        let _ = child.wait().await;
        debug!(video_id, "prewarmed yt-dlp stream closed by consumer");
        return Ok(());
    }

    let status = child.wait().await;
    let stderr_text = stderr_task.await.unwrap_or_default();

    let exit_ok = status.as_ref().is_ok_and(std::process::ExitStatus::success);
    if !emitted_any_bytes || !exit_ok {
        let snippet: String = stderr_text.chars().take(240).collect();
        let reason = if snippet.is_empty() {
            format!(
                "yt-dlp exited with {:?} (0 audio bytes)",
                status.ok().and_then(|s| s.code())
            )
        } else {
            snippet
        };
        let is_bot_check = is_youtube_bot_check_error(&reason);
        return Err(AttemptError {
            reason,
            is_bot_check,
            emitted_any_bytes,
        });
    }

    debug!(video_id, "prewarmed yt-dlp stream finished cleanly");
    Ok(())
}

async fn record_prewarm_failure(
    video_id: &str,
    err: &AttemptError,
    ready_tx: &watch::Sender<StreamReadiness>,
    recent_errors: &Arc<Mutex<HashMap<String, RecordedError>>>,
    last_bot_check: &Arc<Mutex<Option<RecordedError>>>,
) {
    warn!(
        video_id,
        is_bot_check = err.is_bot_check,
        emitted_any_bytes = err.emitted_any_bytes,
        reason = %err.reason,
        "prewarmed yt-dlp audio stream failed"
    );
    let _ = ready_tx.send(StreamReadiness::Failed {
        reason: err.reason.clone(),
        is_bot_check: err.is_bot_check,
    });
    let rec = RecordedError {
        reason: err.reason.clone(),
        is_bot_check: err.is_bot_check,
        recorded_at: Instant::now(),
    };
    {
        let mut guard = recent_errors.lock().await;
        guard.retain(|_, v| v.recorded_at.elapsed() < RECENT_ERROR_TTL);
        guard.insert(video_id.to_string(), rec.clone());
    }
    if err.is_bot_check {
        let mut guard = last_bot_check.lock().await;
        *guard = Some(rec);
    }
}

fn prune_expired(entries: &mut HashMap<String, PrewarmedStream>) {
    entries.retain(|_, v| v.created_at.elapsed() < PREWARM_TTL);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_executable(path: &std::path::Path, body: &str) {
        std::fs::write(path, body).unwrap();
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }

    #[tokio::test]
    async fn prewarmer_streams_bytes_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-prewarm.sh");
        make_executable(&script, "#!/usr/bin/env bash\nprintf 'HELLO-AUDIO-BYTES'\n");

        let prewarmer = StreamPrewarmer::new(script.to_string_lossy().into_owned());
        let status = prewarmer
            .prewarm_and_probe("5NV6Rdv1a3I".to_string(), Duration::from_secs(2))
            .await;
        assert_eq!(status, PreflightStatus::Ready);

        let mut rx = prewarmer
            .take("5NV6Rdv1a3I")
            .await
            .expect("prewarmed stream should be claimable");
        let mut collected = Vec::new();
        while let Some(chunk) = rx.recv().await {
            collected.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(collected, b"HELLO-AUDIO-BYTES");
        assert!(prewarmer.take("5NV6Rdv1a3I").await.is_none());

        let disabled = StreamPrewarmer::disabled();
        disabled.prewarm("5NV6Rdv1a3I".to_string());
        assert!(disabled.take("5NV6Rdv1a3I").await.is_none());
    }

    #[tokio::test]
    async fn prewarmer_detects_bot_check_and_never_serves_empty_stream() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-bot-fail.sh");
        make_executable(
            &script,
            "#!/usr/bin/env bash\necho 'ERROR: [youtube] Sign in to confirm you are not a bot' >&2\nexit 1\n",
        );

        let prewarmer = StreamPrewarmer::new(script.to_string_lossy().into_owned());
        let status = prewarmer
            .prewarm_and_probe("CVigm_9XHj0".to_string(), Duration::from_secs(2))
            .await;
        match status {
            PreflightStatus::Failed {
                reason,
                is_bot_check,
            } => {
                assert!(is_bot_check);
                assert!(reason.contains("not a bot"));
            }
            other => panic!("expected Failed bot-check status, got {other:?}"),
        }
        assert!(prewarmer.take("CVigm_9XHj0").await.is_none());
        let diag = prewarmer.last_error_sync("CVigm_9XHj0").unwrap();
        assert!(diag.1);
    }
}
