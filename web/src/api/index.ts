import type {
  PlaylistDetail,
  PlaylistSummary,
  ReadyResponse,
  ScopesResponse,
  SearchAuditEntry,
  SeekResponse,
  StatusResponse,
  Track,
  WhatsAppSendResult,
} from '../types';
import { API_BASE, fetchJson } from './client';

export function fetchReady(signal?: AbortSignal): Promise<ReadyResponse> {
  return fetchJson<ReadyResponse>('/readyz', { signal });
}

export function fetchScopes(signal?: AbortSignal): Promise<ScopesResponse> {
  return fetchJson<ScopesResponse>(`${API_BASE}/scopes`, { signal });
}

export function fetchStatus(
  scope: string,
  historyLimit = 30,
  signal?: AbortSignal,
): Promise<StatusResponse> {
  const params = new URLSearchParams({
    scope,
    history_limit: String(historyLimit),
    global_history: 'true',
  });
  return fetchJson<StatusResponse>(`${API_BASE}/status?${params.toString()}`, { signal });
}

export async function fetchPlaylists(signal?: AbortSignal): Promise<PlaylistSummary[]> {
  const data = await fetchJson<{ playlists: PlaylistSummary[] }>(`${API_BASE}/playlists`, {
    signal,
  });
  return data.playlists ?? [];
}

export function fetchPlaylistDetail(name: string, signal?: AbortSignal): Promise<PlaylistDetail> {
  return fetchJson<PlaylistDetail>(`${API_BASE}/playlists/${encodeURIComponent(name)}`, { signal });
}

export async function fetchAudits(limit = 25, signal?: AbortSignal): Promise<SearchAuditEntry[]> {
  const data = await fetchJson<{ audits: SearchAuditEntry[] }>(
    `${API_BASE}/audits?limit=${limit}`,
    { signal },
  );
  return data.audits ?? [];
}

export function playTrack(query: string, scope: string, replaceQueue: boolean): Promise<unknown> {
  return fetchJson(`${API_BASE}/play`, {
    method: 'POST',
    body: JSON.stringify({ query, scope, replace_queue: replaceQueue }),
  });
}

export function addToQueue(query: string, scope: string): Promise<unknown> {
  return fetchJson(`${API_BASE}/queue`, {
    method: 'POST',
    body: JSON.stringify({ query, scope }),
  });
}

export function clearQueue(scope: string): Promise<unknown> {
  return fetchJson(`${API_BASE}/queue?scope=${encodeURIComponent(scope)}`, {
    method: 'DELETE',
  });
}

export function seekPlayback(scope: string, deltaSecs: number): Promise<SeekResponse> {
  return fetchJson<SeekResponse>(`${API_BASE}/seek`, {
    method: 'POST',
    body: JSON.stringify({ scope, delta_secs: deltaSecs }),
  });
}

export function sendToWhatsApp(
  scope: string,
  track?: Pick<Track, 'video_id' | 'title' | 'artist'>,
  locale?: string,
): Promise<WhatsAppSendResult> {
  return fetchJson<WhatsAppSendResult>(`${API_BASE}/whatsapp/send`, {
    method: 'POST',
    body: JSON.stringify({
      scope,
      video_id: track?.video_id,
      title: track?.title,
      artist: track?.artist,
      locale,
    }),
  });
}

export function playPlaylist(
  name: string,
  mode: 'sequential' | 'random',
  scope: string,
): Promise<unknown> {
  return fetchJson(`${API_BASE}/playlists/${encodeURIComponent(name)}/play`, {
    method: 'POST',
    body: JSON.stringify({ mode, scope, replace_queue: true }),
  });
}
