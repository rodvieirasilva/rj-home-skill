use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use serde_json::{json, Value};

use crate::error::AppError;
use crate::playback::Track;
pub use crate::youtube::innertube_parse::{
    parse_duration_label, parse_radio_mix_response, parse_search_response,
};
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
