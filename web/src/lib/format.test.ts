import { describe, expect, it } from 'vitest';
import {
  clampProgressPercent,
  estimateCurrentOffsetMs,
  formatDurationMs,
  formatTimestamp,
  isSyntheticScope,
  pickDefaultScope,
  shortScopeLabel,
  youtubeThumbnailUrl,
  youtubeWatchUrl,
} from './format';

describe('format utilities', () => {
  it('formats durations across seconds, minutes, and hours', () => {
    expect(formatDurationMs(0)).toBe('0:00');
    expect(formatDurationMs(-5000)).toBe('0:00');
    expect(formatDurationMs(65_000)).toBe('1:05');
    expect(formatDurationMs(3_661_000)).toBe('1:01:01');
  });

  it('clamps progress percentages safely', () => {
    expect(clampProgressPercent(30_000, undefined)).toBe(0);
    expect(clampProgressPercent(30_000, 0)).toBe(0);
    expect(clampProgressPercent(-1000, 100)).toBe(0);
    expect(clampProgressPercent(50_000, 200)).toBe(25);
    expect(clampProgressPercent(999_000, 100)).toBe(100);
  });

  it('formats timestamps and handles empty or invalid dates', () => {
    expect(formatTimestamp(null, 'en')).toBe('');
    expect(formatTimestamp(undefined, 'en')).toBe('');
    expect(formatTimestamp('not-a-date', 'en')).toBe('not-a-date');
    const formatted = formatTimestamp('2026-04-12T15:30:00Z', 'en-US');
    expect(formatted.length).toBeGreaterThan(0);
  });

  it('formats short scope labels cleanly', () => {
    expect(shortScopeLabel('default')).toBe('default (CLI / shared)');
    expect(shortScopeLabel('device:amzn1.ask.device.ABCDEF12345678')).toBe('Echo (12345678)');
    expect(shortScopeLabel('room-living')).toBe('room-living');
  });

  it('picks default scope prioritizing URL param, Echo device, then fallback', () => {
    const scopes = [
      { scope_id: 'device:KEEPALIVE_PROBE', is_playing: false, updated_at: '2026-04-12T00:00:00Z' },
      { scope_id: 'default', is_playing: false, updated_at: '2026-04-12T00:00:00Z' },
      {
        scope_id: 'device:amzn1.ask.device.ECHO9999',
        is_playing: true,
        updated_at: '2026-04-12T01:00:00Z',
      },
    ];
    expect(pickDefaultScope(scopes, 'default')).toBe('default');
    expect(pickDefaultScope(scopes, 'unknown-scope')).toBe('device:amzn1.ask.device.ECHO9999');
    expect(pickDefaultScope(scopes)).toBe('device:amzn1.ask.device.ECHO9999');
    expect(pickDefaultScope([])).toBe('default');
    expect(pickDefaultScope([{ scope_id: 'custom', is_playing: false, updated_at: '' }])).toBe(
      'custom',
    );
  });

  it('builds YouTube watch and thumbnail URLs', () => {
    expect(youtubeWatchUrl('dQw4w9WgXcQ')).toBe('https://www.youtube.com/watch?v=dQw4w9WgXcQ');
    expect(youtubeThumbnailUrl({ video_id: 'abc123', thumbnail_url: undefined })).toBe(
      'https://i.ytimg.com/vi/abc123/hqdefault.jpg',
    );
    expect(
      youtubeThumbnailUrl({ video_id: 'abc123', thumbnail_url: 'https://img.example/custom.jpg' }),
    ).toBe('https://img.example/custom.jpg');
  });

  it('estimates live playback offset while playing and filters synthetic scopes', () => {
    expect(isSyntheticScope('device:KEEPALIVE')).toBe(true);
    expect(isSyntheticScope('device:amzn1.ask.device.BENCH')).toBe(true);
    expect(isSyntheticScope('device:amzn1.ask.device.REAL1')).toBe(false);

    const base = Date.parse('2026-04-12T15:00:00Z');
    expect(estimateCurrentOffsetMs(undefined, base)).toBe(0);
    expect(
      estimateCurrentOffsetMs(
        {
          is_playing: false,
          offset_ms: 45_000,
          updated_at: '2026-04-12T15:00:00Z',
          current_track: { video_id: 'v1', title: 'T', artist: 'A', duration_secs: 100 },
        },
        base + 30_000,
      ),
    ).toBe(45_000);
    expect(
      estimateCurrentOffsetMs(
        {
          is_playing: true,
          offset_ms: 45_000,
          updated_at: '2026-04-12T15:00:00Z',
          current_track: { video_id: 'v1', title: 'T', artist: 'A', duration_secs: 100 },
        },
        base + 30_000,
      ),
    ).toBe(75_000);
    expect(
      estimateCurrentOffsetMs(
        {
          is_playing: true,
          offset_ms: 45_000,
          updated_at: '2026-04-12T15:00:00Z',
          current_track: { video_id: 'v1', title: 'T', artist: 'A', duration_secs: 100 },
        },
        base + 90_000,
      ),
    ).toBe(100_000);
  });
});
