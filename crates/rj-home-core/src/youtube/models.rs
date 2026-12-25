use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::playback::Track;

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
