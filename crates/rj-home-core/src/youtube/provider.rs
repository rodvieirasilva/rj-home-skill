use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use tracing::debug;

use crate::error::AppError;
use crate::playback::Track;
use crate::stream::is_valid_video_id;
use crate::youtube::innertube::InnerTubeClient;
pub use crate::youtube::models::YouTubeProvider;
use crate::youtube::models::{ResolvedStream, SearchOutcome};
pub use crate::youtube::parser::{
    parse_resolved_stream_json, parse_search_json, parse_youtube_video_id,
};
use crate::youtube::search::{normalize_voice_query, rank_music_candidates, SearchOptions};

/// Detect YouTube bot-check / sign-in / PO-token rejection messages in `yt-dlp` stderr.
pub fn is_youtube_bot_check_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("sign in to confirm")
        || lower.contains("not a bot")
        || lower.contains("confirm your age")
        || lower.contains("login required")
        || lower.contains("cookies-from-browser")
}

/// Production YouTube adapter backed by fast InnerTube HTTP/2 search + `yt-dlp` fallback/streaming,
/// with bounded TTL cache & cancel-safe single-flight coalescing.
pub struct YtDlpProvider {
    yt_dlp_bin: String,
    pub(crate) yt_dlp_force_ipv4: bool,
    pub(crate) yt_dlp_cookies_file: Option<PathBuf>,
    search_timeout: Duration,
    pub(crate) resolve_timeout: Duration,
    pub(crate) cache_ttl: Duration,
    pub(crate) cache_max_entries: usize,
    default_search: SearchOptions,
    innertube: Option<InnerTubeClient>,
    pub(crate) cache: Mutex<HashMap<String, ResolvedStream>>,
    pub(crate) in_flight: Arc<StdMutex<HashMap<String, Arc<Notify>>>>,
}

impl YtDlpProvider {
    pub fn new(
        yt_dlp_bin: impl Into<String>,
        search_timeout: Duration,
        resolve_timeout: Duration,
        cache_ttl: Duration,
        cache_max_entries: usize,
    ) -> Self {
        Self::with_search_defaults(
            yt_dlp_bin,
            search_timeout,
            resolve_timeout,
            cache_ttl,
            cache_max_entries,
            SearchOptions::default(),
        )
    }

    pub fn with_search_defaults(
        yt_dlp_bin: impl Into<String>,
        search_timeout: Duration,
        resolve_timeout: Duration,
        cache_ttl: Duration,
        cache_max_entries: usize,
        default_search: SearchOptions,
    ) -> Self {
        let bin = yt_dlp_bin.into();
        let use_innertube = bin == "yt-dlp" || bin.ends_with("/yt-dlp");
        let innertube = if use_innertube {
            InnerTubeClient::new().ok()
        } else {
            None
        };
        Self {
            yt_dlp_bin: bin,
            yt_dlp_force_ipv4: false,
            yt_dlp_cookies_file: None,
            search_timeout,
            resolve_timeout,
            cache_ttl,
            cache_max_entries: cache_max_entries.max(8),
            default_search,
            innertube,
            cache: Mutex::new(HashMap::new()),
            in_flight: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    #[must_use]
    pub fn with_yt_dlp_options(mut self, force_ipv4: bool, cookies_file: Option<PathBuf>) -> Self {
        self.yt_dlp_force_ipv4 = force_ipv4;
        self.yt_dlp_cookies_file = cookies_file;
        self
    }

    pub(crate) fn append_common_yt_dlp_args(&self, args: &mut Vec<String>) {
        if self.yt_dlp_force_ipv4 {
            args.push("--force-ipv4".to_string());
        }
        if let Some(ref cookies) = self.yt_dlp_cookies_file {
            if cookies.is_file() {
                args.push("--cookies".to_string());
                args.push(cookies.to_string_lossy().into_owned());
            }
        }
    }

    pub(crate) async fn run_yt_dlp(
        &self,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, AppError> {
        let mut cmd = Command::new(&self.yt_dlp_bin);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let child = cmd
            .spawn()
            .map_err(|e| AppError::upstream(format!("failed to spawn {}: {e}", self.yt_dlp_bin)))?;

        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| AppError::upstream("yt-dlp timed out"))?
            .map_err(|e| AppError::upstream(format!("yt-dlp execution failed: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let snippet: String = stderr.chars().take(240).collect();
            return Err(AppError::upstream(format!(
                "yt-dlp exited with {}: {}",
                output.status,
                snippet.trim()
            )));
        }

        String::from_utf8(output.stdout)
            .map_err(|e| AppError::upstream(format!("yt-dlp invalid utf8 output: {e}")))
    }
}

#[async_trait]
impl YouTubeProvider for YtDlpProvider {
    async fn search(&self, query: &str, limit: usize) -> Result<SearchOutcome, AppError> {
        self.search_with_options(query, limit, &self.default_search)
            .await
    }

    async fn search_with_options(
        &self,
        query: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<SearchOutcome, AppError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(AppError::validation("search query cannot be empty"));
        }
        let capped = limit.clamp(1, 25);

        let is_url = trimmed.starts_with("http://") || trimmed.starts_with("https://");
        let is_video_id = is_valid_video_id(trimmed);
        let normalized = if is_url || is_video_id {
            trimmed.to_string()
        } else {
            normalize_voice_query(trimmed)
        };
        let fetch_count = if is_url || is_video_id {
            capped
        } else {
            capped.max(options.candidate_count.clamp(1, 10))
        };

        if !is_url && !is_video_id {
            if let Some(ref client) = self.innertube {
                match client.search(&normalized, fetch_count, options).await {
                    Ok(tracks) if !tracks.is_empty() => {
                        debug!(
                            raw_query = trimmed,
                            normalized_query = %normalized,
                            lang = %options.lang,
                            region = %options.region,
                            count = tracks.len(),
                            "searching YouTube via InnerTube fast path"
                        );
                        return Ok(SearchOutcome {
                            tracks: rank_music_candidates(&normalized, tracks),
                            is_playlist: false,
                        });
                    }
                    Ok(_) => {
                        debug!(query = %normalized, "InnerTube returned 0 tracks; falling back to yt-dlp");
                    }
                    Err(err) => {
                        crate::log_exception!(warn, err, query = %normalized, "InnerTube search failed; falling back to yt-dlp");
                    }
                }
            }
        }

        let target = if is_url {
            normalized.clone()
        } else if is_video_id {
            format!("https://www.youtube.com/watch?v={normalized}")
        } else {
            format!("ytsearch{fetch_count}:{normalized}")
        };

        let mut args = vec![
            "--flat-playlist".to_string(),
            "--no-warnings".to_string(),
            "--quiet".to_string(),
            "--dump-single-json".to_string(),
        ];
        if !is_url && !is_video_id {
            args.push("--extractor-args".to_string());
            args.push(format!("youtube:lang={}", options.lang));
            args.push("--add-headers".to_string());
            args.push(format!(
                "Accept-Language:{}",
                options.accept_language_header()
            ));
            args.push("--xff".to_string());
            args.push(options.region.clone());
        }
        if is_url {
            args.push("--playlist-end".to_string());
            args.push(capped.to_string());
        }
        args.push(target);

        debug!(
            raw_query = trimmed,
            normalized_query = %normalized,
            lang = %options.lang,
            region = %options.region,
            fetch_count,
            is_url,
            "searching YouTube via yt-dlp"
        );
        let raw = self.run_yt_dlp(&args, self.search_timeout).await?;
        let mut outcome = parse_search_json(&raw, is_url)?;
        if !is_url && !is_video_id {
            outcome.tracks = rank_music_candidates(&normalized, outcome.tracks);
        }
        Ok(outcome)
    }

    async fn related_tracks(
        &self,
        seed_video_id: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<Vec<Track>, AppError> {
        if !is_valid_video_id(seed_video_id) {
            return Ok(vec![]);
        }
        let capped = limit.clamp(1, 20);

        if let Some(ref client) = self.innertube {
            match client.radio_mix(seed_video_id, capped, options).await {
                Ok(tracks) if !tracks.is_empty() => {
                    debug!(
                        seed_video_id,
                        count = tracks.len(),
                        "fetched YouTube Radio Mix via InnerTube"
                    );
                    return Ok(tracks);
                }
                Ok(_) => {}
                Err(err) => {
                    crate::log_exception!(
                        warn,
                        err,
                        seed_video_id,
                        "InnerTube radio mix failed; falling back to yt-dlp"
                    );
                }
            }
        }

        let mix_url =
            format!("https://www.youtube.com/watch?v={seed_video_id}&list=RD{seed_video_id}");
        let args = vec![
            "--flat-playlist".to_string(),
            "--no-warnings".to_string(),
            "--quiet".to_string(),
            "--playlist-end".to_string(),
            (capped + 1).to_string(),
            "--extractor-args".to_string(),
            format!("youtube:lang={}", options.lang),
            "--add-headers".to_string(),
            format!("Accept-Language:{}", options.accept_language_header()),
            "--xff".to_string(),
            options.region.clone(),
            "--dump-single-json".to_string(),
            mix_url,
        ];
        let raw = self.run_yt_dlp(&args, self.search_timeout).await?;
        let outcome = parse_search_json(&raw, true)?;
        Ok(outcome
            .tracks
            .into_iter()
            .filter(|t| t.video_id != seed_video_id)
            .take(capped)
            .collect())
    }

    async fn resolve_stream(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        self.resolve_stream_cached(video_id).await
    }

    async fn invalidate_stream(&self, video_id: &str) {
        self.cache_invalidate(video_id).await;
    }

    async fn check_available(&self) -> Result<String, AppError> {
        let raw = self
            .run_yt_dlp(&["--version".to_string()], Duration::from_secs(5))
            .await?;
        Ok(raw.trim().to_string())
    }
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
