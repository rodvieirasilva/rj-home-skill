use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Grace period beyond a track's remaining duration before a stuck `is_playing` flag auto-expires.
pub const STALE_PLAYBACK_GRACE_SECS: u64 = 120;
/// Maximum duration an unknown-length stream can stay marked `is_playing` without an AudioPlayer event.
pub const STALE_UNKNOWN_DURATION_SECS: u64 = 3 * 3600;

/// Returns `true` when a persisted `is_playing` flag is stale (the track must have already ended
/// or Alexa missed sending `PlaybackStopped`/`PlaybackFinished`).
pub fn is_playback_stale(
    is_playing: bool,
    duration_secs: Option<u64>,
    offset_ms: u64,
    updated_at: &str,
    now: DateTime<Utc>,
) -> bool {
    if !is_playing {
        return false;
    }
    let Ok(updated) = DateTime::parse_from_rfc3339(updated_at) else {
        return false;
    };
    let elapsed_secs = now
        .signed_duration_since(updated.with_timezone(&Utc))
        .num_seconds();
    if elapsed_secs <= 0 {
        return false;
    }
    let max_active_secs = match duration_secs {
        Some(dur) if dur > 0 => dur
            .saturating_sub(offset_ms / 1000)
            .saturating_add(STALE_PLAYBACK_GRACE_SECS),
        _ => STALE_UNKNOWN_DURATION_SECS,
    };
    (elapsed_secs as u64) > max_active_secs
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enqueued_track: Option<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enqueued_token: Option<String>,
    pub offset_ms: u64,
    pub is_playing: bool,
    pub loop_enabled: bool,
    pub shuffle_enabled: bool,
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_at: Option<String>,
    pub updated_at: String,
}

impl PlaybackState {
    pub fn empty(scope_id: &str) -> Self {
        Self {
            scope_id: scope_id.to_string(),
            current_track: None,
            current_token: None,
            enqueued_track: None,
            enqueued_token: None,
            offset_ms: 0,
            is_playing: false,
            loop_enabled: false,
            shuffle_enabled: false,
            consecutive_failures: 0,
            last_error: None,
            last_error_at: None,
            updated_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// Expire `is_playing` in memory if the track's remaining duration plus grace window has passed
    /// with no AudioPlayer callback from Alexa.
    pub fn normalize_staleness(&mut self, now: DateTime<Utc>) {
        let dur = self.current_track.as_ref().and_then(|t| t.duration_secs);
        if is_playback_stale(self.is_playing, dur, self.offset_ms, &self.updated_at, now) {
            self.is_playing = false;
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

/// Summary of a known playback scope (used by Web UI / API to pick the active Echo device).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScopeSummary {
    pub scope_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_artist: Option<String>,
    pub is_playing: bool,
    pub updated_at: String,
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
