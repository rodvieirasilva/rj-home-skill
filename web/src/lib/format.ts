import type { PlaybackState, ScopeSummary, Track } from '../types';

export function formatDurationMs(ms: number): string {
  const totalSecs = Math.max(0, Math.floor((ms || 0) / 1000));
  const hours = Math.floor(totalSecs / 3600);
  const mins = Math.floor((totalSecs % 3600) / 60);
  const secs = totalSecs % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return hours > 0 ? `${hours}:${pad(mins)}:${pad(secs)}` : `${mins}:${pad(secs)}`;
}

export function clampProgressPercent(offsetMs: number, durationSecs?: number): number {
  if (!durationSecs || durationSecs <= 0) return 0;
  const pct = Math.round((Math.max(0, offsetMs) / (durationSecs * 1000)) * 100);
  return Math.max(0, Math.min(100, pct));
}

export function formatTimestamp(iso: string | null | undefined, locale: string): string {
  if (!iso) return '';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  try {
    return new Intl.DateTimeFormat(locale, {
      month: 'short',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
    }).format(date);
  } catch {
    return date.toISOString();
  }
}

export function shortScopeLabel(scopeId: string): string {
  if (scopeId === 'default') return 'default (CLI / shared)';
  if (scopeId.startsWith('device:')) {
    const raw = scopeId.slice(7);
    return `Echo (${raw.slice(-8)})`;
  }
  return scopeId;
}

export function isSyntheticScope(scopeId: string): boolean {
  return scopeId.includes('KEEPALIVE') || scopeId.includes('BENCH');
}

export function pickDefaultScope(scopes: ScopeSummary[], urlScope?: string | null): string {
  const visible = scopes.filter((s) => !isSyntheticScope(s.scope_id));
  if (urlScope && visible.some((s) => s.scope_id === urlScope)) {
    return urlScope;
  }
  const echoFirst = visible.find((s) => s.scope_id.startsWith('device:'));
  return echoFirst?.scope_id ?? visible[0]?.scope_id ?? 'default';
}

export function estimateCurrentOffsetMs(
  state?: Pick<PlaybackState, 'is_playing' | 'offset_ms' | 'updated_at' | 'current_track'>,
  nowMs = Date.now(),
): number {
  if (!state) return 0;
  const base = Math.max(0, state.offset_ms || 0);
  if (!state.is_playing || !state.updated_at) return base;
  const updatedMs = Date.parse(state.updated_at);
  if (Number.isNaN(updatedMs)) return base;
  const elapsed = Math.max(0, nowMs - updatedMs);
  const estimated = base + elapsed;
  const durSecs = state.current_track?.duration_secs;
  if (durSecs && durSecs > 0) {
    return Math.min(estimated, durSecs * 1000);
  }
  return estimated;
}

export function youtubeWatchUrl(videoId: string): string {
  return `https://www.youtube.com/watch?v=${encodeURIComponent(videoId)}`;
}

export function youtubeThumbnailUrl(track: Pick<Track, 'video_id' | 'thumbnail_url'>): string {
  return (
    track.thumbnail_url ||
    `https://i.ytimg.com/vi/${encodeURIComponent(track.video_id)}/hqdefault.jpg`
  );
}
