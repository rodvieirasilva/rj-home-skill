use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde::Deserialize;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use tracing::{debug, info, warn};
use url::Url;

use crate::error::AppError;
use crate::observability::scrub_url;
use crate::playback::Track;
use crate::stream::is_valid_video_id;
use crate::youtube::innertube::InnerTubeClient;
use crate::youtube::models::{ResolvedStream, SearchOutcome};
use crate::youtube::search::{normalize_voice_query, rank_music_candidates, SearchOptions};

/// Port/trait for searching YouTube and resolving playable audio streams.
#[async_trait]
pub trait YouTubeProvider: Send + Sync {
    async fn search(&self, query: &str, limit: usize) -> Result<SearchOutcome, AppError>;
    async fn search_with_options(
        &self,
        query: &str,
        limit: usize,
        _options: &SearchOptions,
    ) -> Result<SearchOutcome, AppError> {
        self.search(query, limit).await
    }
    /// Fetch YouTube's official Radio Mix (`list=RD<video_id>`) tracks for continuous autoplay.
    async fn related_tracks(
        &self,
        _seed_video_id: &str,
        _limit: usize,
        _options: &SearchOptions,
    ) -> Result<Vec<Track>, AppError> {
        Ok(vec![])
    }
    async fn resolve_stream(&self, video_id: &str) -> Result<ResolvedStream, AppError>;
    async fn check_available(&self) -> Result<String, AppError>;
}

/// Production YouTube adapter backed by fast InnerTube HTTP/2 search + `yt-dlp` fallback/streaming,
/// with bounded TTL cache & single-flight coalescing.
pub struct YtDlpProvider {
    yt_dlp_bin: String,
    search_timeout: Duration,
    resolve_timeout: Duration,
    cache_ttl: Duration,
    cache_max_entries: usize,
    default_search: SearchOptions,
    innertube: Option<InnerTubeClient>,
    cache: Mutex<HashMap<String, ResolvedStream>>,
    in_flight: Mutex<HashMap<String, Arc<Notify>>>,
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
        // Only enable direct InnerTube HTTP/2 acceleration when running against the real yt-dlp binary
        // (keeps deterministic tests using fake-yt-dlp.sh completely offline).
        let use_innertube = bin == "yt-dlp" || bin.ends_with("/yt-dlp");
        let innertube = if use_innertube {
            InnerTubeClient::new().ok()
        } else {
            None
        };
        Self {
            yt_dlp_bin: bin,
            search_timeout,
            resolve_timeout,
            cache_ttl,
            cache_max_entries: cache_max_entries.max(8),
            default_search,
            innertube,
            cache: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    async fn run_yt_dlp(&self, args: &[String], timeout: Duration) -> Result<String, AppError> {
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

    async fn resolve_uncached(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
        let args = vec![
            "--no-playlist".to_string(),
            "--no-warnings".to_string(),
            "--quiet".to_string(),
            "--force-ipv4".to_string(),
            "-f".to_string(),
            "bestaudio[ext=m4a]/140/bestaudio[ext=mp3]/bestaudio".to_string(),
            "--dump-single-json".to_string(),
            watch_url,
        ];
        let raw = self.run_yt_dlp(&args, self.resolve_timeout).await?;
        parse_resolved_stream_json(video_id, &raw, self.cache_ttl)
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

        // Fast path: direct Rust HTTP/2 InnerTube search (~300-500ms vs ~2.5s yt-dlp subprocess).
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
                        debug!(
                            query = %normalized,
                            "InnerTube returned 0 tracks; falling back to yt-dlp"
                        );
                    }
                    Err(err) => {
                        warn!(
                            query = %normalized,
                            error = %err,
                            "InnerTube search failed; falling back to yt-dlp"
                        );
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
                    warn!(
                        seed_video_id,
                        error = %err,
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
        if !is_valid_video_id(video_id) {
            return Err(AppError::validation(format!(
                "invalid YouTube video id: {video_id}"
            )));
        }

        if let Some(hit) = self.cache_get(video_id).await {
            debug!(video_id, "stream cache hit");
            return Ok(hit);
        }

        // Single-flight coalescing so concurrent Echo requests or prefetch + play don't spawn duplicate yt-dlp calls.
        loop {
            let wait_notify = {
                let mut flight = self.in_flight.lock().await;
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
                warn!(video_id, error = %err, "failed to resolve YouTube audio stream");
            }

            let notify = {
                let mut flight = self.in_flight.lock().await;
                flight.remove(video_id)
            };
            if let Some(n) = notify {
                n.notify_waiters();
            }
            return result;
        }
    }

    async fn check_available(&self) -> Result<String, AppError> {
        let raw = self
            .run_yt_dlp(&["--version".to_string()], Duration::from_secs(5))
            .await?;
        Ok(raw.trim().to_string())
    }
}

#[derive(Debug, Deserialize)]
struct YtDlpSearchPayload {
    #[serde(rename = "_type")]
    kind: Option<String>,
    id: Option<String>,
    title: Option<String>,
    channel: Option<String>,
    uploader: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    thumbnails: Option<Vec<YtDlpThumb>>,
    entries: Option<Vec<YtDlpEntry>>,
}

#[derive(Debug, Deserialize)]
struct YtDlpEntry {
    id: Option<String>,
    title: Option<String>,
    channel: Option<String>,
    uploader: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    thumbnails: Option<Vec<YtDlpThumb>>,
}

#[derive(Debug, Deserialize)]
struct YtDlpThumb {
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct YtDlpStreamPayload {
    url: Option<String>,
    ext: Option<String>,
    acodec: Option<String>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    #[serde(default)]
    http_headers: HashMap<String, String>,
}

pub fn parse_search_json(raw: &str, was_url: bool) -> Result<SearchOutcome, AppError> {
    let payload: YtDlpSearchPayload = serde_json::from_str(raw)
        .map_err(|e| AppError::upstream(format!("failed to parse yt-dlp search JSON: {e}")))?;

    if let Some(entries) = payload.entries {
        let mut tracks = Vec::new();
        for entry in entries {
            let Some(id) = entry.id.filter(|id| is_valid_video_id(id)) else {
                continue;
            };
            let title = entry
                .title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Untitled Track".to_string());
            let artist = entry
                .channel
                .or(entry.uploader)
                .filter(|a| !a.trim().is_empty())
                .unwrap_or_else(|| "YouTube".to_string());
            let thumb = entry.thumbnail.or_else(|| {
                entry
                    .thumbnails
                    .and_then(|v| v.into_iter().rev().find_map(|t| t.url))
            });
            tracks.push(Track {
                video_id: id,
                title,
                artist,
                duration_secs: entry.duration.map(|d| d.max(0.0) as u64),
                thumbnail_url: thumb,
            });
        }
        let is_playlist =
            was_url && payload.kind.as_deref() == Some("playlist") && tracks.len() > 1;
        return Ok(SearchOutcome {
            tracks,
            is_playlist,
        });
    }

    if let Some(id) = payload.id.filter(|id| is_valid_video_id(id)) {
        let title = payload
            .title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Untitled Track".to_string());
        let artist = payload
            .channel
            .or(payload.uploader)
            .filter(|a| !a.trim().is_empty())
            .unwrap_or_else(|| "YouTube".to_string());
        let thumb = payload.thumbnail.or_else(|| {
            payload
                .thumbnails
                .and_then(|v| v.into_iter().rev().find_map(|t| t.url))
        });
        return Ok(SearchOutcome {
            tracks: vec![Track {
                video_id: id,
                title,
                artist,
                duration_secs: payload.duration.map(|d| d.max(0.0) as u64),
                thumbnail_url: thumb,
            }],
            is_playlist: false,
        });
    }

    Ok(SearchOutcome {
        tracks: vec![],
        is_playlist: false,
    })
}

pub fn parse_resolved_stream_json(
    video_id: &str,
    raw: &str,
    default_ttl: Duration,
) -> Result<ResolvedStream, AppError> {
    let payload: YtDlpStreamPayload = serde_json::from_str(raw)
        .map_err(|e| AppError::upstream(format!("failed to parse yt-dlp stream JSON: {e}")))?;

    let url = payload
        .url
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| AppError::upstream("yt-dlp did not return a playable stream URL"))?;

    let ext = payload
        .ext
        .unwrap_or_else(|| "m4a".to_string())
        .to_lowercase();
    let acodec = payload.acodec.unwrap_or_default().to_lowercase();

    let (content_type, requires_transcode) = match ext.as_str() {
        "m4a" | "mp4" => ("audio/mp4".to_string(), false),
        "aac" => ("audio/aac".to_string(), false),
        "mp3" => ("audio/mpeg".to_string(), false),
        _ if acodec.starts_with("mp4a") => ("audio/mp4".to_string(), false),
        _ => ("audio/aac".to_string(), true),
    };

    let now = Utc::now().timestamp();
    let default_exp = now + (default_ttl.as_secs() as i64);
    let url_exp = extract_expire_param(&url).map(|e| e - 300);
    let expires_at_unix = match url_exp {
        Some(e) if e > now + 60 => e.min(default_exp),
        _ => default_exp,
    };

    Ok(ResolvedStream {
        video_id: video_id.to_string(),
        url,
        content_type,
        ext,
        requires_transcode,
        content_length: payload.filesize.or(payload.filesize_approx),
        expires_at_unix,
        http_headers: payload.http_headers,
    })
}

fn extract_expire_param(raw_url: &str) -> Option<i64> {
    let parsed = Url::parse(raw_url).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == "expire")
        .and_then(|(_, v)| v.parse::<i64>().ok())
}

/// Extract a YouTube video ID from common watch/youtu.be/shorts URLs.
pub fn parse_youtube_video_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if is_valid_video_id(trimmed) {
        return Some(trimmed.to_string());
    }
    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "youtu.be" {
        let seg = parsed.path_segments()?.next()?;
        return is_valid_video_id(seg).then(|| seg.to_string());
    }
    if host.ends_with("youtube.com") {
        if let Some((_, v)) = parsed.query_pairs().find(|(k, _)| k == "v") {
            return is_valid_video_id(&v).then(|| v.into_owned());
        }
        let mut segs = parsed.path_segments()?;
        if matches!(segs.next(), Some("shorts" | "embed" | "live")) {
            let id = segs.next()?;
            return is_valid_video_id(id).then(|| id.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_youtube_video_ids_from_various_urls() {
        assert_eq!(
            parse_youtube_video_id("https://www.youtube.com/watch?v=5NV6Rdv1a3I&t=12"),
            Some("5NV6Rdv1a3I".to_string())
        );
        assert_eq!(
            parse_youtube_video_id("https://youtu.be/fJ9rUzIMcZQ"),
            Some("fJ9rUzIMcZQ".to_string())
        );
        assert_eq!(
            parse_youtube_video_id("https://music.youtube.com/watch?v=kJQP7kiw5Fk"),
            Some("kJQP7kiw5Fk".to_string())
        );
        assert_eq!(parse_youtube_video_id("not a url"), None);
    }

    #[test]
    fn parses_search_and_stream_json() {
        let search_json = r#"{
            "_type": "playlist",
            "entries": [
                {"id": "5NV6Rdv1a3I", "title": "Get Lucky", "channel": "Daft Punk", "duration": 249.0},
                {"id": "bad", "title": "Skip Me"}
            ]
        }"#;
        let outcome = parse_search_json(search_json, false).unwrap();
        assert_eq!(outcome.tracks.len(), 1);
        assert!(!outcome.is_playlist);
        assert_eq!(outcome.tracks[0].title, "Get Lucky");
        assert_eq!(outcome.tracks[0].artist, "Daft Punk");

        let stream_m4a = r#"{"url":"https://rr2.googlevideo.com/videoplayback?expire=9999999999","ext":"m4a","acodec":"mp4a.40.2","filesize":4025466}"#;
        let resolved =
            parse_resolved_stream_json("5NV6Rdv1a3I", stream_m4a, Duration::from_secs(600))
                .unwrap();
        assert_eq!(resolved.content_type, "audio/mp4");
        assert!(!resolved.requires_transcode);
        assert_eq!(resolved.content_length, Some(4_025_466));

        let stream_opus =
            r#"{"url":"https://rr2.googlevideo.com/videoplayback","ext":"webm","acodec":"opus"}"#;
        let resolved_opus =
            parse_resolved_stream_json("5NV6Rdv1a3I", stream_opus, Duration::from_secs(600))
                .unwrap();
        assert_eq!(resolved_opus.content_type, "audio/aac");
        assert!(resolved_opus.requires_transcode);
    }

    #[tokio::test]
    async fn yt_dlp_provider_executes_search_caches_stream_and_handles_errors() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script_path = dir.path().join("fake-yt-dlp.sh");
        let counter_path = dir.path().join("resolve-count.txt");
        let script = format!(
            "#!/usr/bin/env bash\n\
             case \"$*\" in\n\
               *--version*) echo '2026.12.06-mock'; exit 0 ;;\n\
               *fail-query*) echo 'simulated yt-dlp failure' >&2; exit 1 ;;\n\
               *--flat-playlist*)\n\
                 echo '{{\"_type\":\"playlist\",\"entries\":[{{\"id\":\"5NV6Rdv1a3I\",\"title\":\"Get Lucky\",\"channel\":\"Daft Punk\",\"duration\":249}}]}}'\n\
                 exit 0 ;;\n\
               *--dump-single-json*)\n\
                 echo 1 >> \"{}\"\n\
                 echo '{{\"url\":\"https://rr1.googlevideo.com/videoplayback?expire=9999999999\",\"ext\":\"m4a\",\"acodec\":\"mp4a.40.2\",\"filesize\":4025466,\"http_headers\":{{\"User-Agent\":\"MockUA\"}}}}'\n\
                 exit 0 ;;\n\
             esac\n\
             exit 1\n",
            counter_path.display()
        );
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let provider = std::sync::Arc::new(YtDlpProvider::new(
            script_path.to_str().unwrap(),
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_mins(10),
            8,
        ));

        assert_eq!(provider.check_available().await.unwrap(), "2026.12.06-mock");

        let outcome = provider.search("Get Lucky", 3).await.unwrap();
        assert_eq!(outcome.tracks.len(), 1);
        assert_eq!(outcome.tracks[0].video_id, "5NV6Rdv1a3I");

        assert!(provider.search("fail-query", 1).await.is_err());
        assert!(provider.search("   ", 1).await.is_err());
        assert!(provider.resolve_stream("bad").await.is_err());

        // Concurrent resolve_stream calls coalesce via single-flight + cache hit
        let p1 = provider.clone();
        let p2 = provider.clone();
        let (r1, r2) = tokio::join!(
            p1.resolve_stream("5NV6Rdv1a3I"),
            p2.resolve_stream("5NV6Rdv1a3I")
        );
        let s1 = r1.unwrap();
        let s2 = r2.unwrap();
        assert_eq!(s1.content_type, "audio/mp4");
        assert_eq!(
            s2.http_headers.get("User-Agent").map(String::as_str),
            Some("MockUA")
        );

        let s3 = provider.resolve_stream("5NV6Rdv1a3I").await.unwrap();
        assert_eq!(s3.video_id, "5NV6Rdv1a3I");
        let invocations = std::fs::read_to_string(&counter_path)
            .unwrap()
            .lines()
            .count();
        assert_eq!(
            invocations, 1,
            "single-flight + cache should invoke yt-dlp once"
        );
    }
}
