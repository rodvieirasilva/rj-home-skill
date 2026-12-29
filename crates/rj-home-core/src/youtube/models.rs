use std::collections::HashMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::playback::Track;
use crate::youtube::search::SearchOptions;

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
    /// Evict a cached stream URL (e.g., after an upstream 403 Forbidden) so the next resolve fetches fresh metadata.
    async fn invalidate_stream(&self, _video_id: &str) {}
    async fn check_available(&self) -> Result<String, AppError>;
}

/// Outcome of a fast YouTube query or URL/playlist resolution.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchOutcome {
    pub tracks: Vec<Track>,
    pub is_playlist: bool,
}

/// Resolved upstream audio stream ready for Alexa Echo proxying.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedStream {
    pub video_id: String,
    pub url: String,
    pub content_type: String,
    pub ext: String,
    pub requires_transcode: bool,
    pub content_length: Option<u64>,
    pub expires_at_unix: i64,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub http_headers: HashMap<String, String>,
}
