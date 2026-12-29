use std::collections::HashMap;
use std::time::Duration;

use chrono::Utc;
use serde::Deserialize;
use url::Url;

use crate::error::AppError;
use crate::playback::Track;
use crate::stream::is_valid_video_id;
use crate::youtube::models::{ResolvedStream, SearchOutcome};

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
}
