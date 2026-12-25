use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use serde_json::{json, Value};

use crate::error::AppError;
use crate::playback::Track;
use crate::stream::is_valid_video_id;
use crate::youtube::search::SearchOptions;

const INNERTUBE_SEARCH_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";
const INNERTUBE_NEXT_URL: &str = "https://www.youtube.com/youtubei/v1/next?prettyPrint=false";
const INNERTUBE_CLIENT_VERSION: &str = "2.20261201.00.00";

/// Fast direct HTTP/2 client for YouTube's public InnerTube search and Radio Mix (`RD<id>`) endpoints.
///
/// Avoids Python startup overhead (~2s) on text searches and radio mixes, reducing search latency
/// from ~2.5s to ~0.3-0.5s while keeping `yt-dlp` as an automatic fallback.
#[derive(Clone)]
pub struct InnerTubeClient {
    http: reqwest::Client,
}

impl InnerTubeClient {
    pub fn new() -> Result<Self, AppError> {
        let http = reqwest::Client::builder()
            .local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(4))
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .map_err(|e| AppError::internal(format!("failed to build innertube http client: {e}")))?;
        Ok(Self { http })
    }

    pub async fn search(
        &self,
        query: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<Vec<Track>, AppError> {
        let payload = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": INNERTUBE_CLIENT_VERSION,
                    "hl": options.lang,
                    "gl": options.region,
                }
            },
            "query": query,
        });

        let resp = self
            .http
            .post(INNERTUBE_SEARCH_URL)
            .header("Accept-Language", options.accept_language_header())
            .json(&payload)
            .send()
            .await
            .map_err(|e| AppError::upstream(format!("innertube search request failed: {e}")))?;

        if !resp.status().is_success() {
            return Err(AppError::upstream(format!(
                "innertube search returned HTTP {}",
                resp.status()
            )));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| AppError::upstream(format!("innertube search invalid json: {e}")))?;
        Ok(parse_search_response(&body, limit))
    }

    pub async fn radio_mix(
        &self,
        seed_video_id: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<Vec<Track>, AppError> {
        let payload = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": INNERTUBE_CLIENT_VERSION,
                    "hl": options.lang,
                    "gl": options.region,
                }
            },
            "videoId": seed_video_id,
            "playlistId": format!("RD{seed_video_id}"),
        });

        let resp = self
            .http
            .post(INNERTUBE_NEXT_URL)
            .header("Accept-Language", options.accept_language_header())
            .json(&payload)
            .send()
            .await
            .map_err(|e| AppError::upstream(format!("innertube next request failed: {e}")))?;

        if !resp.status().is_success() {
            return Err(AppError::upstream(format!(
                "innertube next returned HTTP {}",
                resp.status()
            )));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| AppError::upstream(format!("innertube next invalid json: {e}")))?;
        Ok(parse_radio_mix_response(&body, seed_video_id, limit))
    }
}

/// Extract ordered tracks from an InnerTube `/youtubei/v1/search` JSON response.
pub fn parse_search_response(root: &Value, limit: usize) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    collect_renderers(root, "videoRenderer", limit, None, &mut seen, &mut tracks);
    tracks
}

/// Extract ordered related tracks from an InnerTube `/youtubei/v1/next` (`RD<video_id>`) JSON response.
pub fn parse_radio_mix_response(root: &Value, seed_video_id: &str, limit: usize) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    collect_renderers(
        root,
        "playlistPanelVideoRenderer",
        limit,
        Some(seed_video_id),
        &mut seen,
        &mut tracks,
    );
    tracks
}

fn collect_renderers(
    node: &Value,
    renderer_key: &str,
    limit: usize,
    exclude_video_id: Option<&str>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Track>,
) {
    if out.len() >= limit {
        return;
    }
    match node {
        Value::Object(map) => {
            if let Some(renderer) = map.get(renderer_key) {
                if let Some(track) = parse_video_renderer(renderer) {
                    let is_excluded = exclude_video_id == Some(track.video_id.as_str());
                    if !is_excluded && seen.insert(track.video_id.clone()) {
                        out.push(track);
                        if out.len() >= limit {
                            return;
                        }
                    }
                }
            }
            for val in map.values() {
                collect_renderers(val, renderer_key, limit, exclude_video_id, seen, out);
                if out.len() >= limit {
                    return;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_renderers(item, renderer_key, limit, exclude_video_id, seen, out);
                if out.len() >= limit {
                    return;
                }
            }
        }
        _ => {}
    }
}

fn parse_video_renderer(renderer: &Value) -> Option<Track> {
    let video_id = renderer
        .get("videoId")
        .and_then(Value::as_str)
        .filter(|id| is_valid_video_id(id))?
        .to_string();

    let title = extract_text(renderer.get("title"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled Track".to_string());

    let artist = extract_text(renderer.get("ownerText"))
        .or_else(|| extract_text(renderer.get("shortBylineText")))
        .or_else(|| extract_text(renderer.get("longBylineText")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "YouTube".to_string());

    let duration_secs =
        extract_text(renderer.get("lengthText")).and_then(|s| parse_duration_label(&s));

    let thumbnail_url = renderer
        .get("thumbnail")
        .and_then(|t| t.get("thumbnails"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|item| item.get("url"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    Some(Track {
        video_id,
        title,
        artist,
        duration_secs,
        thumbnail_url,
    })
}

fn extract_text(node: Option<&Value>) -> Option<String> {
    let v = node?;
    if let Some(simple) = v.get("simpleText").and_then(Value::as_str) {
        let trimmed = simple.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let combined: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(Value::as_str))
            .collect();
        let trimmed = combined.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Parse YouTube duration strings like `"3:21"` or `"1:02:15"` into seconds.
pub fn parse_duration_label(label: &str) -> Option<u64> {
    let mut total: u64 = 0;
    let parts: Vec<&str> = label.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    for part in parts {
        let num: u64 = part.trim().parse().ok()?;
        total = total.checked_mul(60)?.checked_add(num)?;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_duration_labels() {
        assert_eq!(parse_duration_label("3:21"), Some(201));
        assert_eq!(parse_duration_label("1:02:15"), Some(3735));
        assert_eq!(parse_duration_label("LIVE"), None);
    }

    #[test]
    fn parses_innertube_search_and_radio_mix_payloads() {
        let search_body = json!({
            "contents": {
                "twoColumnSearchResultsRenderer": {
                    "primaryContents": {
                        "sectionListRenderer": {
                            "contents": [{
                                "itemSectionRenderer": {
                                    "contents": [
                                        {
                                            "videoRenderer": {
                                                "videoId": "AsV3zDQKklg",
                                                "title": {"runs": [{"text": "Amy Winehouse - Monkey Man"}]},
                                                "ownerText": {"runs": [{"text": "Amy Winehouse"}]},
                                                "lengthText": {"simpleText": "3:21"},
                                                "thumbnail": {"thumbnails": [{"url": "https://i.ytimg.com/vi/AsV3zDQKklg/hqdefault.jpg"}]}
                                            }
                                        },
                                        {
                                            "videoRenderer": {
                                                "videoId": "bad",
                                                "title": {"simpleText": "Invalid"}
                                            }
                                        }
                                    ]
                                }
                            }]
                        }
                    }
                }
            }
        });

        let search_tracks = parse_search_response(&search_body, 5);
        assert_eq!(search_tracks.len(), 1);
        assert_eq!(search_tracks[0].video_id, "AsV3zDQKklg");
        assert_eq!(search_tracks[0].artist, "Amy Winehouse");
        assert_eq!(search_tracks[0].duration_secs, Some(201));

        let next_body = json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "playlist": {
                        "playlist": {
                            "contents": [
                                {
                                    "playlistPanelVideoRenderer": {
                                        "videoId": "AsV3zDQKklg",
                                        "title": {"simpleText": "Amy Winehouse - Monkey Man"},
                                        "shortBylineText": {"runs": [{"text": "Amy Winehouse"}]},
                                        "lengthText": {"simpleText": "3:21"}
                                    }
                                },
                                {
                                    "playlistPanelVideoRenderer": {
                                        "videoId": "9PpWBS3mf7w",
                                        "title": {"simpleText": "I Heard It Through The Grapevine"},
                                        "shortBylineText": {"runs": [{"text": "Amy Winehouse"}]},
                                        "lengthText": {"simpleText": "3:46"}
                                    }
                                },
                                {
                                    "playlistPanelVideoRenderer": {
                                        "videoId": "jAGE7J9rjro",
                                        "title": {"runs": [{"text": "Valerie (Live)"}]},
                                        "shortBylineText": {"runs": [{"text": "Amy Winehouse"}]},
                                        "lengthText": {"simpleText": "3:44"}
                                    }
                                }
                            ]
                        }
                    }
                }
            }
        });

        let mix = parse_radio_mix_response(&next_body, "AsV3zDQKklg", 5);
        assert_eq!(mix.len(), 2);
        assert_eq!(mix[0].video_id, "9PpWBS3mf7w");
        assert_eq!(mix[1].video_id, "jAGE7J9rjro");
    }
}
