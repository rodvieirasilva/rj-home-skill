use serde::{Deserialize, Serialize};

/// Canonical YouTube audio track metadata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

impl Track {
    pub fn watch_url(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.video_id)
    }

    pub fn display_thumbnail(&self) -> String {
        self.thumbnail_url
            .clone()
            .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", self.video_id))
    }
}

/// Persisted playback state for a device/user scope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaybackState {
    pub scope_id: String,
    pub current_track: Option<Track>,
    pub current_token: Option<String>,
    pub offset_ms: u64,
    pub is_playing: bool,
    pub loop_enabled: bool,
    pub shuffle_enabled: bool,
    pub consecutive_failures: u32,
    pub updated_at: String,
}

impl PlaybackState {
    pub fn empty(scope_id: &str) -> Self {
        Self {
            scope_id: scope_id.to_string(),
            current_track: None,
            current_token: None,
            offset_ms: 0,
            is_playing: false,
            loop_enabled: false,
            shuffle_enabled: false,
            consecutive_failures: 0,
            updated_at: chrono::Utc::now().to_rfc3339(),
        }
    }
}

/// A queued track waiting to play.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueItem {
    pub id: i64,
    pub position: i64,
    pub track: Track,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
    pub created_at: String,
}

/// A previously played track in history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: i64,
    pub track: Track,
    pub played_at: String,
}

/// Composite status snapshot (prevents N+1 waterfalls for CLI/UI clients).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaybackSnapshot {
    pub state: PlaybackState,
    pub queue: Vec<QueueItem>,
    pub recent_history: Vec<HistoryEntry>,
}

/// Playback ordering mode for named playlists.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum PlaylistPlayMode {
    #[default]
    Sequential,
    Random,
}

/// Summary metadata for a named playlist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaylistSummary {
    pub id: i64,
    pub name: String,
    pub track_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

/// A track stored in a named playlist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaylistTrack {
    pub id: i64,
    pub position: i64,
    pub track: Track,
    pub added_at: String,
}

/// Detailed view of a named playlist including all ordered tracks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaylistDetail {
    pub summary: PlaylistSummary,
    pub tracks: Vec<PlaylistTrack>,
}

/// Compact candidate summary stored inside search audit records for debugging voice/search quality.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditCandidate {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
}

impl From<&Track> for AuditCandidate {
    fn from(t: &Track) -> Self {
        Self {
            video_id: t.video_id.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            duration_secs: t.duration_secs,
        }
    }
}

/// Input payload for recording a voice/API/CLI search audit event.
#[derive(Debug, Clone)]
pub struct SearchAuditInput {
    pub source: String,
    pub intent: Option<String>,
    pub scope_id: String,
    pub locale: Option<String>,
    pub search_lang: Option<String>,
    pub search_region: Option<String>,
    pub raw_query: String,
    pub normalized_query: String,
    pub outcome: String,
    pub chosen_track: Option<Track>,
    pub candidates: Vec<AuditCandidate>,
    pub error_message: Option<String>,
    pub duration_ms: u64,
}

/// Persisted audit record showing what was requested, how it was normalized, what YouTube returned, and what played.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchAuditEntry {
    pub id: i64,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    pub scope_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_region: Option<String>,
    pub raw_query: String,
    pub normalized_query: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_video_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_artist: Option<String>,
    pub candidates: Vec<AuditCandidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub duration_ms: u64,
    pub created_at: String,
}
