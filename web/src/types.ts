export interface Track {
  video_id: string;
  title: string;
  artist: string;
  duration_secs?: number;
  thumbnail_url?: string;
}

export interface PlaybackState {
  scope_id: string;
  current_track: Track | null;
  current_token: string | null;
  enqueued_track?: Track | null;
  enqueued_token?: string | null;
  offset_ms: number;
  is_playing: boolean;
  loop_enabled: boolean;
  shuffle_enabled: boolean;
  consecutive_failures: number;
  last_error?: string | null;
  last_error_at?: string | null;
  updated_at: string;
}

export interface QueueItem {
  id: number;
  position: number;
  track: Track;
  requested_by?: string;
  created_at: string;
}

export interface HistoryEntry {
  id: number;
  track: Track;
  played_at: string;
}

export interface PlaybackSnapshot {
  state: PlaybackState;
  queue: QueueItem[];
  recent_history: HistoryEntry[];
}

export interface StatusResponse {
  snapshot: PlaybackSnapshot;
  modules: string[];
  public_base_url: string;
}

export interface ScopeSummary {
  scope_id: string;
  current_title?: string;
  current_artist?: string;
  is_playing: boolean;
  updated_at: string;
}

export interface ScopesResponse {
  scopes: ScopeSummary[];
  whatsapp_configured: boolean;
}

export interface PlaylistSummary {
  id: number;
  name: string;
  track_count: number;
  created_at: string;
  updated_at: string;
}

export interface PlaylistTrack {
  id: number;
  position: number;
  track: Track;
  added_at: string;
}

export interface PlaylistDetail {
  summary: PlaylistSummary;
  tracks: PlaylistTrack[];
}

export interface SearchAuditEntry {
  id: number;
  source: string;
  intent?: string;
  scope_id: string;
  locale?: string;
  raw_query: string;
  normalized_query: string;
  outcome: string;
  chosen_video_id?: string;
  chosen_title?: string;
  chosen_artist?: string;
  error_message?: string;
  duration_ms: number;
  created_at: string;
}

export interface ReadyResponse {
  status: string;
  checks: {
    sqlite: string;
    yt_dlp: string;
    alexa_skill_id: string;
    waxum?: string;
  };
  modules: string[];
}

export interface WhatsAppSendResult {
  to: string;
  video_id: string;
  watch_url: string;
  text: string;
}

export interface SeekResponse {
  scope_id: string;
  offset_ms: number;
  state: PlaybackState;
}
