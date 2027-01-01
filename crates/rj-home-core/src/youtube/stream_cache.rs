use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use tokio::sync::Notify;
use tracing::{debug, info};

use crate::error::AppError;
use crate::observability::scrub_url;
use crate::stream::is_valid_video_id;
use crate::youtube::models::ResolvedStream;
use crate::youtube::parser::parse_resolved_stream_json;
use crate::youtube::provider::{is_youtube_bot_check_error, YtDlpProvider};

/// Cancel-safe RAII guard ensuring `in_flight` entries are always removed and waiters woken on drop.
struct InFlightGuard {
    map: Arc<StdMutex<HashMap<String, Arc<Notify>>>>,
    video_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let notify = self
            .map
            .lock()
            .ok()
            .and_then(|mut guard| guard.remove(&self.video_id));
        if let Some(n) = notify {
            n.notify_waiters();
        }
    }
}

impl YtDlpProvider {
    pub(crate) async fn resolve_stream_cached(
        &self,
        video_id: &str,
    ) -> Result<ResolvedStream, AppError> {
        if !is_valid_video_id(video_id) {
            return Err(AppError::validation(format!(
                "invalid YouTube video id: {video_id}"
            )));
        }

        if let Some(hit) = self.cache_get(video_id).await {
            debug!(video_id, "stream cache hit");
            return Ok(hit);
        }

        loop {
            let wait_notify = {
                let mut flight = self
                    .in_flight
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(existing) = flight.get(video_id) {
                    Some(existing.clone())
                } else {
                    flight.insert(video_id.to_string(), Arc::new(Notify::new()));
                    None
                }
            };

            if let Some(notify) = wait_notify {
                notify.notified().await;
                if let Some(hit) = self.cache_get(video_id).await {
                    return Ok(hit);
                }
                continue;
            }

            let _guard = InFlightGuard {
                map: self.in_flight.clone(),
                video_id: video_id.to_string(),
            };

            let result = self.resolve_uncached(video_id).await;
            if let Ok(ref stream) = result {
                info!(
                    video_id,
                    ext = %stream.ext,
                    transcode = stream.requires_transcode,
                    upstream = %scrub_url(&stream.url),
                    "resolved YouTube audio stream"
                );
                self.cache_put(stream.clone()).await;
            } else if let Err(ref err) = result {
                crate::log_exception!(
                    warn,
                    err,
                    video_id,
                    "failed to resolve YouTube audio stream"
                );
            }
            return result;
        }
    }

    async fn resolve_uncached(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
        let mut args = vec![
            "--no-playlist".to_string(),
            "--no-warnings".to_string(),
            "--quiet".to_string(),
        ];
        self.append_common_yt_dlp_args(&mut args);
        args.extend([
            "-f".to_string(),
            "bestaudio[ext=m4a]/140/bestaudio[ext=mp3]/bestaudio".to_string(),
            "--dump-single-json".to_string(),
            watch_url.clone(),
        ]);

        match self.run_yt_dlp(&args, self.resolve_timeout).await {
            Ok(raw) => parse_resolved_stream_json(video_id, &raw, self.cache_ttl),
            Err(first_err) if is_youtube_bot_check_error(&first_err.to_string()) => {
                crate::log_exception!(
                    warn,
                    first_err,
                    video_id,
                    "yt-dlp hit YouTube bot check; retrying with fallback player clients"
                );
                let mut fallback_args = vec![
                    "--no-playlist".to_string(),
                    "--no-warnings".to_string(),
                    "--quiet".to_string(),
                    "--extractor-args".to_string(),
                    "youtube:player_client=tv,android_vr,mweb".to_string(),
                ];
                if let Some(ref cookies) = self.yt_dlp_cookies_file {
                    if cookies.is_file() {
                        fallback_args.push("--cookies".to_string());
                        fallback_args.push(cookies.to_string_lossy().into_owned());
                    }
                }
                fallback_args.extend([
                    "-f".to_string(),
                    "bestaudio[ext=m4a]/140/bestaudio[ext=mp3]/bestaudio".to_string(),
                    "--dump-single-json".to_string(),
                    watch_url,
                ]);
                let raw = self
                    .run_yt_dlp(&fallback_args, self.resolve_timeout)
                    .await
                    .map_err(|_| first_err)?;
                parse_resolved_stream_json(video_id, &raw, self.cache_ttl)
            }
            Err(err) => Err(err),
        }
    }

    pub(crate) async fn cache_invalidate(&self, video_id: &str) {
        let mut guard = self.cache.lock().await;
        guard.remove(video_id);
    }

    async fn cache_get(&self, video_id: &str) -> Option<ResolvedStream> {
        let now = Utc::now().timestamp();
        let guard = self.cache.lock().await;
        guard
            .get(video_id)
            .filter(|entry| entry.expires_at_unix > now + 30)
            .cloned()
    }

    async fn cache_put(&self, stream: ResolvedStream) {
        let mut guard = self.cache.lock().await;
        if guard.len() >= self.cache_max_entries {
            let now = Utc::now().timestamp();
            guard.retain(|_, v| v.expires_at_unix > now);
            if guard.len() >= self.cache_max_entries {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.expires_at_unix)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                }
            }
        }
        guard.insert(stream.video_id.clone(), stream);
    }
}
