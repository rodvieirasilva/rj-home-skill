use rj_home_core::playback::{
    PlaybackSnapshot, PlaybackState, QueueItem, ScopeSummary, SearchAuditEntry, Track,
};
use rj_home_core::youtube::ResolvedStream;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct ScopeQuery {
    pub scope: Option<String>,
    pub history_limit: Option<usize>,
    pub global_history: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct PlayRequest {
    pub query: String,
    pub scope: Option<String>,
    #[serde(default)]
    pub replace_queue: bool,
}

#[derive(Debug, Deserialize)]
pub struct QueueAddRequest {
    pub query: String,
    pub scope: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    pub q: String,
    pub limit: Option<usize>,
    #[serde(default)]
    pub resolve_stream: bool,
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AuditsResponse {
    pub audits: Vec<SearchAuditEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StatusResponse {
    pub snapshot: PlaybackSnapshot,
    pub modules: Vec<String>,
    pub public_base_url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlayResponse {
    pub scope_id: String,
    pub replaced_queue: bool,
    pub queued: Vec<QueueItem>,
    pub stream_url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueListResponse {
    pub scope_id: String,
    pub items: Vec<QueueItem>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueClearResponse {
    pub scope_id: String,
    pub cleared: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub is_playlist: bool,
    pub tracks: Vec<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_stream: Option<ResolvedStream>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_stream_url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ScopesResponse {
    pub scopes: Vec<ScopeSummary>,
    pub whatsapp_configured: bool,
}

#[derive(Debug, Deserialize)]
pub struct SeekRequest {
    pub scope: Option<String>,
    pub delta_secs: Option<i64>,
    pub position_secs: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SeekResponse {
    pub scope_id: String,
    pub offset_ms: u64,
    pub state: PlaybackState,
}

#[derive(Debug, Deserialize)]
pub struct WhatsAppSendRequest {
    pub scope: Option<String>,
    pub video_id: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub to: Option<String>,
    pub locale: Option<String>,
}
