import { afterEach, describe, expect, it, vi } from 'vitest';
import { getCorrelationContext, setCorrelationContext, setLogLevel } from '../lib/logger';
import { ApiError, fetchJson } from './client';
import {
  addToQueue,
  clearQueue,
  fetchAudits,
  fetchPlaylistDetail,
  fetchPlaylists,
  fetchReady,
  fetchScopes,
  fetchStatus,
  playPlaylist,
  playTrack,
  seekPlayback,
  sendToWhatsApp,
} from './index';

afterEach(() => {
  setCorrelationContext({ requestId: null, scope: 'default' });
  setLogLevel('warn');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function mockFetchOk(body: unknown, reqId = 'srv-req-1') {
  const fn = vi.fn().mockResolvedValue({
    ok: true,
    status: 200,
    headers: new Headers({ 'content-type': 'application/json', 'x-request-id': reqId }),
    json: async () => body,
    text: async () => JSON.stringify(body),
  });
  vi.stubGlobal('fetch', fn);
  return fn;
}

describe('API client & endpoint helpers', () => {
  it('injects x-request-id, captures server correlation id, and returns JSON', async () => {
    const fetchMock = mockFetchOk({ ok: true }, 'srv-123');
    const data = await fetchJson<{ ok: boolean }>('/api/v1/test', {
      method: 'POST',
      body: JSON.stringify({ a: 1 }),
    });
    expect(data).toEqual({ ok: true });
    expect(getCorrelationContext().requestId).toBe('srv-123');
    const init = fetchMock.mock.calls[0]?.[1] as RequestInit;
    const headers = new Headers(init.headers);
    expect(headers.get('x-request-id')).toBeTruthy();
    expect(headers.get('content-type')).toBe('application/json');
  });

  it('parses RFC 9457 JSON error detail and plain-text errors into ApiError', async () => {
    setLogLevel('silent');
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValueOnce({
        ok: false,
        status: 400,
        headers: new Headers({
          'content-type': 'application/problem+json',
          'x-request-id': 'err-req-1',
        }),
        json: async () => ({ title: 'Bad Request', detail: 'Track not playing' }),
      }),
    );

    await expect(fetchJson('/api/v1/seek')).rejects.toMatchObject({
      name: 'Error',
      status: 400,
      message: 'Track not playing',
      requestId: 'err-req-1',
    });

    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValueOnce({
        ok: false,
        status: 502,
        headers: new Headers({ 'content-type': 'text/plain' }),
        text: async () => 'Bad Gateway upstream',
      }),
    );

    await expect(fetchJson('/api/v1/status')).rejects.toBeInstanceOf(ApiError);
  });

  it('calls all typed endpoint helpers with expected paths and methods', async () => {
    const fetchMock = mockFetchOk({ playlists: [], audits: [], scopes: [] });

    await fetchReady();
    await fetchScopes();
    await fetchStatus('device:echo1', 15);
    expect(await fetchPlaylists()).toEqual([]);
    await fetchPlaylistDetail('rock classics');
    expect(await fetchAudits(10)).toEqual([]);
    await playTrack('bohemian rhapsody', 'device:echo1', true);
    await addToQueue('hotel california', 'device:echo1');
    await clearQueue('device:echo1');
    await seekPlayback('device:echo1', 30);
    await sendToWhatsApp(
      'device:echo1',
      { video_id: 'v1', title: 'Song', artist: 'Band' },
      'pt-BR',
    );
    await playPlaylist('rock classics', 'random', 'device:echo1');

    const urls = fetchMock.mock.calls.map((c) => c[0]);
    expect(urls).toEqual([
      '/readyz',
      '/api/v1/scopes',
      '/api/v1/status?scope=device%3Aecho1&history_limit=15&global_history=true',
      '/api/v1/playlists',
      '/api/v1/playlists/rock%20classics',
      '/api/v1/audits?limit=10',
      '/api/v1/play',
      '/api/v1/queue',
      '/api/v1/queue?scope=device%3Aecho1',
      '/api/v1/seek',
      '/api/v1/whatsapp/send',
      '/api/v1/playlists/rock%20classics/play',
    ]);
  });
});
